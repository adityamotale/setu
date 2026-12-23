mod error;
mod traits;
mod types;

fn main() {}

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
