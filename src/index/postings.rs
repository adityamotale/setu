//! Bridges extracted symbols and anchors into inverted-index and trigram postings.
//!
//! All returned posting lists are deterministically sorted ascending by `(token, id)` or
//! `(trigram, symbol_id)` for stable storage writes.

use std::collections::HashMap;

use crate::types::{Anchor, AnchorId, AnchorPosting, Posting, Symbol, SymbolId};

use super::normalize::{tokenize_identifier, tokenize_text};
use super::trigram::extract_trigrams;

/// Token matched in `Symbol::name` or `Symbol::qualified_name`.
pub(crate) const FIELD_NAME: u8 = 1 << 0;
/// Token matched in the symbol's relative file path.
pub(crate) const FIELD_PATH: u8 = 1 << 1;
/// Token matched in `Symbol::signature`.
pub(crate) const FIELD_SIGNATURE: u8 = 1 << 2;
/// Token matched in `Symbol::docstring`.
pub(crate) const FIELD_DOCSTRING: u8 = 1 << 3;

type SymbolPostingList = Vec<(String, Posting)>;
type TrigramPostingList = Vec<([u8; 3], SymbolId)>;

/// Builds sorted inverted-index and trigram postings for all symbols in a single file.
pub(crate) fn build_symbol_postings(
    file_path: &str,
    symbols: &[Symbol],
) -> (SymbolPostingList, TrigramPostingList) {
    let path_tokens = tokenize_identifier(file_path);
    let mut posting_map: HashMap<(String, SymbolId), (u8, u16)> = HashMap::new();
    let mut trigram_postings: Vec<([u8; 3], SymbolId)> = Vec::new();

    for sym in symbols {
        for tok in tokenize_identifier(&sym.name)
            .into_iter()
            .chain(tokenize_identifier(&sym.qualified_name))
        {
            add_symbol_term(&mut posting_map, tok, sym.id, FIELD_NAME);
        }

        for tok in &path_tokens {
            add_symbol_term(&mut posting_map, tok.clone(), sym.id, FIELD_PATH);
        }

        for tok in tokenize_text(&sym.signature) {
            add_symbol_term(&mut posting_map, tok, sym.id, FIELD_SIGNATURE);
        }

        for tok in tokenize_text(&sym.docstring) {
            add_symbol_term(&mut posting_map, tok, sym.id, FIELD_DOCSTRING);
        }

        let mut sym_trigrams = extract_trigrams(&sym.name);
        sym_trigrams.extend(extract_trigrams(&sym.qualified_name));
        sym_trigrams.sort_unstable();
        sym_trigrams.dedup();
        for tri in sym_trigrams {
            trigram_postings.push((tri, sym.id));
        }
    }

    let mut symbol_postings: Vec<(String, Posting)> = posting_map
        .into_iter()
        .map(|((token, symbol_id), (field_mask, term_freq))| {
            (
                token,
                Posting {
                    symbol_id,
                    field_mask,
                    term_freq,
                },
            )
        })
        .collect();

    symbol_postings.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.symbol_id.cmp(&b.1.symbol_id)));
    trigram_postings.sort_unstable();

    (symbol_postings, trigram_postings)
}

/// Builds sorted inverted-index postings for extracted anchors.
///
/// Falls back to `tokenize_identifier` when `tokenize_text` yields no tokens so short UI labels
/// (for example `"OK"` or `"Go"`) remain searchable.
pub(crate) fn build_anchor_postings(anchors: &[Anchor]) -> Vec<(String, AnchorPosting)> {
    let mut posting_map: HashMap<(String, AnchorId), u16> = HashMap::new();

    for anchor in anchors {
        let mut tokens = tokenize_text(&anchor.text);
        if tokens.is_empty() {
            tokens = tokenize_identifier(&anchor.text);
        }

        for tok in tokens {
            let freq = posting_map.entry((tok, anchor.id)).or_insert(0);
            *freq = freq.saturating_add(1);
        }
    }

    let mut postings: Vec<(String, AnchorPosting)> = posting_map
        .into_iter()
        .map(|((token, anchor_id), term_freq)| {
            (
                token,
                AnchorPosting {
                    anchor_id,
                    term_freq,
                },
            )
        })
        .collect();

    postings.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.anchor_id.cmp(&b.1.anchor_id)));
    postings
}

fn add_symbol_term(
    map: &mut HashMap<(String, SymbolId), (u8, u16)>,
    token: String,
    symbol_id: SymbolId,
    field_bit: u8,
) {
    let entry = map.entry((token, symbol_id)).or_insert((0, 0));
    entry.0 |= field_bit;
    entry.1 = entry.1.saturating_add(1);
}

#[cfg(test)]
mod tests {
    use super::{
        FIELD_DOCSTRING, FIELD_NAME, FIELD_PATH, FIELD_SIGNATURE, build_anchor_postings,
        build_symbol_postings,
    };
    use crate::types::{
        Anchor, AnchorId, AnchorOwner, AnchorScope, FileId, Symbol, SymbolId, SymbolKind,
    };

    #[test]
    fn symbol_postings_or_field_masks_and_accumulate_freq() {
        let sym = Symbol {
            id: SymbolId(1),
            file_id: FileId(0),
            name: "hash".to_string(),
            qualified_name: "utils::hash".to_string(),
            kind: SymbolKind::Function,
            start_line: 0,
            end_line: 2,
            start_byte: 0,
            end_byte: 30,
            signature: "fn hash(input: &[u8])".to_string(),
            docstring: "Computes hash value".to_string(),
            is_test: false,
            is_public: true,
        };

        let (postings, trigrams) = build_symbol_postings("src/hash.rs", &[sym]);
        let hash_entry = postings
            .iter()
            .find(|(tok, _)| tok == "hash")
            .expect("hash posting");
        assert_eq!(
            hash_entry.1.field_mask,
            FIELD_NAME | FIELD_PATH | FIELD_SIGNATURE | FIELD_DOCSTRING
        );
        // name(1) + qualified_name(1) + path(1) + signature(1) + docstring(1)
        assert_eq!(hash_entry.1.term_freq, 5);

        let mut sorted = postings.clone();
        sorted.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.symbol_id.cmp(&b.1.symbol_id)));
        assert_eq!(postings, sorted);
        assert!(trigrams.contains(&(*b"has", SymbolId(1))));
        assert!(trigrams.contains(&(*b"ash", SymbolId(1))));
    }

    #[test]
    fn anchor_postings_handle_normal_short_and_empty_text() {
        let anchors = vec![
            Anchor {
                id: AnchorId(1),
                file_id: FileId(0),
                owner: AnchorOwner::Structural("h1".to_string()),
                scope: AnchorScope::UiText,
                text: "Total Revenue".to_string(),
                line: 0,
            },
            Anchor {
                id: AnchorId(2),
                file_id: FileId(0),
                owner: AnchorOwner::Structural("btn".to_string()),
                scope: AnchorScope::UiText,
                text: "OK".to_string(),
                line: 1,
            },
            Anchor {
                id: AnchorId(3),
                file_id: FileId(0),
                owner: AnchorOwner::Structural("empty".to_string()),
                scope: AnchorScope::UiText,
                text: "   ".to_string(),
                line: 2,
            },
        ];

        let postings = build_anchor_postings(&anchors);
        assert!(
            postings
                .iter()
                .any(|(t, p)| t == "total" && p.anchor_id == AnchorId(1))
        );
        assert!(
            postings
                .iter()
                .any(|(t, p)| t == "revenue" && p.anchor_id == AnchorId(1))
        );
        assert!(
            postings
                .iter()
                .any(|(t, p)| t == "ok" && p.anchor_id == AnchorId(2))
        );
        assert!(!postings.iter().any(|(_, p)| p.anchor_id == AnchorId(3)));
    }
}
