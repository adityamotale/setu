//! CLI entry point for Setu's extraction pipeline.
//!
//! Reads a repository root from `argv[1]`, walks indexable files, reads non-binary sources
//! within `MAX_FILE_BYTES`, runs parallel tree-sitter extraction, and prints summary timing to
//! `stderr`. stdout is reserved for the future MCP transport.

mod error;
mod extract;
mod io;
mod traits;
mod types;

fn main() {
    let Some(root_arg) = std::env::args_os().nth(1) else {
        return;
    };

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
    let mut total_symbols: usize = 0;
    let mut total_anchors: usize = 0;

    for result in extracted {
        match result {
            Ok(file) => {
                total_symbols += file.symbols.len();
                total_anchors += file.anchors.len();
            }
            Err(err) => {
                eprintln!("extract error: {err}");
            }
        }
    }

    let elapsed_ms = start.elapsed().as_millis();
    eprintln!(
        "extracted {file_count} files, {total_symbols} symbols, {total_anchors} anchors in {elapsed_ms} ms"
    );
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
