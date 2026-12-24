//! CLI entry point for Setu's extraction pipeline.
//!
//! Reads a repository root from `argv[1]`, walks indexable files, reads non-binary sources
//! within `MAX_FILE_BYTES`, runs parallel tree-sitter extraction, and prints summary timing to
//! `stderr`. stdout is reserved for the future MCP transport.

mod error;
mod extract;
mod index;
mod io;
mod search;
mod store;
mod traits;
mod types;

use crate::search::{AnchorSearchQuery, RepoMapRequest, SearchEngine, SymbolSearchQuery};
use crate::store::TurboStore;
use crate::traits::StorageEngine;
use crate::types::{
    Anchor, AnchorId, AnchorOwner, FileId, FileIndexBatch, FileMeta, RawAnchorOwner, Symbol,
    SymbolId,
};

fn main() {
    let Some(root_arg) = std::env::args_os().nth(1) else {
        return;
    };
    let query_arg = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "TurboStore".to_string());

    let start = std::time::Instant::now();
    let root = std::path::PathBuf::from(root_arg);
    let files = match io::walk_repo(&root) {
        Ok(files) => files,
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    };

    let mut batch = Vec::with_capacity(files.len());
    for file in &files {
        match io::read_source_file(&file.abs_path, io::MAX_FILE_BYTES) {
            Ok(Some(bytes)) => {
                let lang = io::detect_language(&file.abs_path);
                batch.push((lang, file.rel_path.clone(), bytes));
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("error reading {}: {err}", file.rel_path);
                std::process::exit(1);
            }
        }
    }

    let file_count = batch.len();
    let extracted = extract::extract_batch_parallel(&batch);

    let mut next_file_id: u32 = 0;
    let mut next_symbol_id: u32 = 0;
    let mut next_anchor_id: u32 = 0;

    let mut total_symbols: usize = 0;
    let mut total_anchors: usize = 0;
    let mut total_symbol_postings: usize = 0;
    let mut total_trigrams: usize = 0;
    let mut file_records: Vec<(FileId, String, Vec<String>, Vec<Symbol>)> =
        Vec::with_capacity(extracted.len());
    let mut store_dir = std::env::temp_dir();
    store_dir.push(format!("setu_smoke_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&store_dir);
    let mut store_batches: Vec<FileIndexBatch> = Vec::with_capacity(extracted.len());

    for (item, result) in batch.iter().zip(extracted) {
        match result {
            Ok(file) => {
                let file_id = FileId(next_file_id);
                next_file_id = next_file_id.saturating_add(1);

                let mut symbols = Vec::with_capacity(file.symbols.len());
                for raw in file.symbols {
                    let id = SymbolId(next_symbol_id);
                    next_symbol_id = next_symbol_id.saturating_add(1);
                    symbols.push(Symbol {
                        id,
                        file_id,
                        name: raw.name,
                        qualified_name: raw.qualified_name,
                        kind: raw.kind,
                        start_line: raw.start_line,
                        end_line: raw.end_line,
                        start_byte: raw.start_byte,
                        end_byte: raw.end_byte,
                        signature: raw.signature,
                        docstring: raw.docstring,
                        is_test: raw.is_test,
                        is_public: raw.is_public,
                    });
                }

                let mut anchors = Vec::with_capacity(file.anchors.len());
                for raw in file.anchors {
                    let id = AnchorId(next_anchor_id);
                    next_anchor_id = next_anchor_id.saturating_add(1);
                    let owner = match raw.owner {
                        RawAnchorOwner::SymbolIndex(idx) => symbols
                            .get(idx)
                            .map(|s| AnchorOwner::Symbol(s.id))
                            .unwrap_or_else(|| AnchorOwner::Structural(String::new())),
                        RawAnchorOwner::Structural(tag) => AnchorOwner::Structural(tag),
                    };
                    anchors.push(Anchor {
                        id,
                        file_id,
                        owner,
                        scope: raw.scope,
                        text: raw.text,
                        line: raw.line,
                    });
                }

                let (sym_postings, trigrams) = index::build_symbol_postings(&item.1, &symbols);
                let anchor_postings = index::build_anchor_postings(&anchors);

                total_symbols += symbols.len();
                total_anchors += anchors.len();
                total_symbol_postings += sym_postings.len();
                total_trigrams += trigrams.len();

                file_records.push((file_id, item.1.clone(), file.imports, symbols.clone()));
                store_batches.push(FileIndexBatch {
                    file: FileMeta {
                        id: file_id,
                        path: item.1.clone(),
                        language: item.0,
                        content_hash: io::hash_content(&item.2),
                        modified_unix_secs: 0,
                        size_bytes: item.2.len() as u64,
                    },
                    symbols,
                    anchors,
                    symbol_postings: sym_postings,
                    trigram_postings: trigrams,
                    anchor_postings,
                });
            }
            Err(err) => {
                eprintln!("extract error: {err}");
            }
        }
    }

    let import_inputs: Vec<index::FileImportInput<'_>> = file_records
        .iter()
        .map(|(file_id, rel_path, imports, _)| index::FileImportInput {
            file_id: *file_id,
            rel_path,
            imports,
        })
        .collect();
    let centrality = index::compute_file_centrality(&import_inputs);

    let mut top_file = "-";
    let mut top_score = -1.0_f32;
    for (file_id, rel_path, _, symbols) in &file_records {
        let score = centrality.get(file_id).copied().unwrap_or(0.0);
        for sym in symbols {
            let _ = index::score_symbol_centrality(score, sym.is_public, sym.is_test);
        }
        if score > top_score {
            top_score = score;
            top_file = rel_path.as_str();
        }
    }

    let extract_ms = start.elapsed().as_millis();
    let mut open_ms = 0u128;
    let mut bulk_ms = 0u128;
    let mut flush_ms = 0u128;
    let mut reindex_us = 0u128;
    let mut query_us = 0u128;
    let mut anchor_query_us = 0u128;
    let mut repo_map_us = 0u128;
    let mut repo_map_files = 0usize;
    let mut repo_map_tokens = 0usize;
    let mut search_hits = Vec::new();
    let mut anchor_hits = Vec::new();

    let sample_reindex = store_batches.first().cloned();
    let open_t = std::time::Instant::now();
    match TurboStore::open_with_estimate(&store_dir, files.len()) {
        Ok(mut store) => {
            open_ms = open_t.elapsed().as_millis();

            let bulk_t = std::time::Instant::now();
            if let Err(err) = store.bulk_index(store_batches) {
                eprintln!("store bulk_index error: {err}");
            }
            bulk_ms = bulk_t.elapsed().as_millis();

            let flush_t = std::time::Instant::now();
            if let Err(err) = store.flush() {
                eprintln!("store flush error: {err}");
            }
            flush_ms = flush_t.elapsed().as_millis();

            if let Some(batch) = sample_reindex {
                let reindex_t = std::time::Instant::now();
                if let Err(err) = store.upsert_file_index(batch) {
                    eprintln!("store reindex error: {err}");
                }
                reindex_us = reindex_t.elapsed().as_micros();
            }

            match SearchEngine::from_store_with_centrality(&store, centrality) {
                Ok(engine) => {
                    let map_t = std::time::Instant::now();
                    if let Ok(map) = engine.get_repo_map(
                        &store,
                        &RepoMapRequest {
                            path_prefix: None,
                            max_tokens: 1_500,
                            include_tests: false,
                        },
                    ) {
                        repo_map_files = map.files_included;
                        repo_map_tokens = map.estimated_tokens;
                    }
                    repo_map_us = map_t.elapsed().as_micros();

                    let query_t = std::time::Instant::now();
                    if let Ok(hits) = engine.search_symbols(
                        &store,
                        &SymbolSearchQuery {
                            query: &query_arg,
                            limit: 10,
                            kind: None,
                            language: None,
                            path_prefix: None,
                            include_tests: true,
                        },
                    ) {
                        search_hits = hits;
                    }
                    query_us = query_t.elapsed().as_micros();

                    let anchor_t = std::time::Instant::now();
                    if let Ok(hits) = engine.search_anchored(
                        &store,
                        &AnchorSearchQuery {
                            query: &query_arg,
                            limit: 10,
                            scope: None,
                            path_prefix: None,
                        },
                    ) {
                        anchor_hits = hits;
                    }
                    anchor_query_us = anchor_t.elapsed().as_micros();
                }
                Err(err) => {
                    eprintln!("search engine init error: {err}");
                }
            }
        }
        Err(err) => {
            eprintln!("store open error: {err}");
        }
    }
    let _ = std::fs::remove_dir_all(&store_dir);

    let elapsed_ms = start.elapsed().as_millis();
    eprintln!(
        "files={file_count} symbols={total_symbols} anchors={total_anchors} symbol_postings={total_symbol_postings} trigrams={total_trigrams} top_file={top_file} elapsed_ms={elapsed_ms}"
    );
    eprintln!(
        "phases: extract_ms={extract_ms} open_ms={open_ms} bulk_ms={bulk_ms} flush_ms={flush_ms} reindex_us={reindex_us} repo_map_us={repo_map_us} query_us={query_us} anchor_query_us={anchor_query_us}"
    );
    eprintln!("repo_map: files_included={repo_map_files} estimated_tokens={repo_map_tokens}");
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
