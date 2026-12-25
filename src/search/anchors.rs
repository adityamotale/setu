//! AST-scoped anchor search engine (`search_anchored`).
//!
//! Queries inverted anchor postings populated by `build_anchor_postings`, pre-ranks candidate
//! `AnchorId`s by BM25 + token coverage before hydrating from storage, and resolves each hit's
//! owning symbol (cached per query) or structural tag.

use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::index::{tokenize_identifier, tokenize_text};
use crate::traits::StorageEngine;
use crate::types::{
    AnchorId, AnchorOwner, AnchorScope, FileId, FileMeta, Symbol, SymbolId, SymbolKind,
};

use super::repo_map::is_test_path;
use super::symbols::normalize_path_prefix;

const MIN_LIMIT: usize = 1;
const MAX_LIMIT: usize = 50;

/// Parameters controlling a `search_anchored` query.
#[derive(Clone, Debug)]
pub(crate) struct AnchorSearchQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) limit: usize,
    pub(crate) scope: Option<AnchorScope>,
    pub(crate) path_prefix: Option<&'a str>,
    pub(crate) include_tests: bool,
}

/// Resolved owning symbol or structural descriptor for an anchor hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedAnchorOwner {
    Symbol {
        symbol_id: SymbolId,
        qualified_name: String,
        kind: SymbolKind,
        start_line: u32,
        end_line: u32,
    },
    Structural(String),
}

/// Ranked anchor search result returned by `search_anchored`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AnchorHit {
    pub(crate) anchor_id: AnchorId,
    pub(crate) scope: AnchorScope,
    pub(crate) text: String,
    pub(crate) file_path: String,
    pub(crate) line: u32,
    pub(crate) owner: ResolvedAnchorOwner,
    pub(crate) score: f32,
}

#[derive(Copy, Clone, Debug)]
struct AnchorCandidate {
    bm25_score: f32,
    matched_tokens: usize,
}

/// Executes an AST-scoped anchor search against `store`.
///
/// `files` and `file_centrality` supply cached metadata and centrality scores (missing centrality
/// defaults to `0.0`). Hits are sorted deterministically by score descending, then file path,
/// line, and anchor ID ascending.
pub(crate) fn search_anchored<S: StorageEngine>(
    store: &S,
    files: &HashMap<FileId, FileMeta>,
    file_centrality: &HashMap<FileId, f32>,
    req: &AnchorSearchQuery<'_>,
) -> Result<Vec<AnchorHit>> {
    let trimmed = req.query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    // Mirror `build_anchor_postings`: fall back to `tokenize_identifier` for short labels.
    let mut raw_tokens = tokenize_text(trimmed);
    if raw_tokens.is_empty() {
        raw_tokens = tokenize_identifier(trimmed);
    }

    let mut unique_tokens = Vec::new();
    let mut seen_tok = HashSet::new();
    for tok in raw_tokens {
        if seen_tok.insert(tok.clone()) {
            unique_tokens.push(tok);
        }
    }
    if unique_tokens.is_empty() {
        return Ok(Vec::new());
    }

    let limit = req.limit.clamp(MIN_LIMIT, MAX_LIMIT);
    let query_lower = trimmed.to_lowercase();
    let has_delimiter_cue = query_lower.contains('_') || query_lower.contains('.');
    let norm_prefix = req.path_prefix.map(normalize_path_prefix);

    let mut candidates: HashMap<AnchorId, AnchorCandidate> = HashMap::new();
    let base_corpus = (files.len().saturating_mul(8)).max(1);

    for tok in &unique_tokens {
        let postings = store.get_anchor_postings(tok)?;
        if postings.is_empty() {
            continue;
        }
        let df = postings.len() as f32;
        let n = base_corpus.max(postings.len()) as f32;
        let idf = (((n - df + 0.5) / (df + 0.5)).max(0.0) + 1.0).ln();

        for p in postings {
            let tf = f32::from(p.term_freq);
            let tf_sat = tf / (tf + 1.2);
            let entry = candidates.entry(p.anchor_id).or_insert(AnchorCandidate {
                bm25_score: 0.0,
                matched_tokens: 0,
            });
            entry.bm25_score += idf * tf_sat;
            entry.matched_tokens = entry.matched_tokens.saturating_add(1);
        }
    }

    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let total_q = unique_tokens.len() as f32;
    let mut ranked_ids: Vec<(AnchorId, f32)> = candidates
        .into_iter()
        .map(|(id, accum)| {
            let coverage = 1.0 + 0.5 * (accum.matched_tokens as f32 / total_q);
            let pre = accum.bm25_score * coverage;
            (id, if pre.is_finite() { pre } else { 0.0 })
        })
        .collect();
    ranked_ids.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));

    let base_cap = (limit * 12).max(96);
    let max_hydrate = (base_cap * 4).min(ranked_ids.len());
    let mut hydrated_count = 0usize;
    let mut raw_match_count = 0usize;
    let mut hits: Vec<AnchorHit> = Vec::with_capacity(limit);
    let mut symbol_cache: HashMap<SymbolId, Option<Symbol>> = HashMap::new();

    while hydrated_count < max_hydrate {
        let next_end = (hydrated_count + base_cap).min(max_hydrate);
        for &(anchor_id, bm25_score) in &ranked_ids[hydrated_count..next_end] {
            let Some(anchor) = store.get_anchor(anchor_id)? else {
                continue;
            };
            if let Some(scope) = req.scope
                && anchor.scope != scope
            {
                continue;
            }
            let Some(file) = files.get(&anchor.file_id) else {
                continue;
            };
            if let Some(ref prefix) = norm_prefix
                && !prefix.is_empty()
                && !file.path.starts_with(prefix.as_str())
            {
                continue;
            }
            if !req.include_tests && is_test_path(&file.path) {
                continue;
            }

            let owner = match anchor.owner {
                AnchorOwner::Symbol(sym_id) => {
                    let cached = if let Some(entry) = symbol_cache.get(&sym_id) {
                        entry.as_ref()
                    } else {
                        let fetched = store.get_symbol(sym_id)?;
                        symbol_cache.insert(sym_id, fetched);
                        symbol_cache.get(&sym_id).and_then(Option::as_ref)
                    };
                    if let Some(sym) = cached {
                        if !req.include_tests && sym.is_test {
                            continue;
                        }
                        ResolvedAnchorOwner::Symbol {
                            symbol_id: sym.id,
                            qualified_name: sym.qualified_name.clone(),
                            kind: sym.kind,
                            start_line: sym.start_line,
                            end_line: sym.end_line,
                        }
                    } else {
                        ResolvedAnchorOwner::Structural("unknown".to_string())
                    }
                }
                AnchorOwner::Structural(tag) => ResolvedAnchorOwner::Structural(tag),
            };

            let anchor_trimmed = anchor.text.trim();
            let anchor_lower = anchor_trimmed.to_lowercase();
            let is_raw_match = anchor_lower.contains(&query_lower);
            if is_raw_match {
                raw_match_count += 1;
            }
            let match_bonus =
                if anchor_trimmed.eq_ignore_ascii_case(trimmed) || anchor_lower == query_lower {
                    if has_delimiter_cue {
                        120.0_f32
                    } else {
                        100.0_f32
                    }
                } else if is_raw_match {
                    if has_delimiter_cue {
                        80.0_f32
                    } else {
                        40.0_f32
                    }
                } else {
                    0.0_f32
                };

            let cent = file_centrality.get(&anchor.file_id).copied().unwrap_or(0.0);
            let raw = (match_bonus + bm25_score) * (1.0 + 0.20 * cent.clamp(0.0, 1.0));
            let score = if raw.is_finite() { raw } else { 0.0 };

            hits.push(AnchorHit {
                anchor_id: anchor.id,
                scope: anchor.scope,
                text: anchor.text,
                file_path: file.path.clone(),
                line: anchor.line,
                owner,
                score,
            });
        }
        hydrated_count = next_end;
        if (!has_delimiter_cue && hits.len() >= limit)
            || (has_delimiter_cue && raw_match_count >= limit)
        {
            break;
        }
    }

    if has_delimiter_cue && raw_match_count > 0 {
        hits.retain(|h| h.text.trim().to_lowercase().contains(&query_lower));
    }

    hits.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then(a.line.cmp(&b.line))
            .then(a.anchor_id.cmp(&b.anchor_id))
    });

    // Prune weak token-only tail hits when an exact (>= 100) or strong phrase (>= 40) match exists.
    if let Some(top_score) = hits.first().map(|h| h.score)
        && top_score >= 40.0
    {
        let floor = top_score * 0.25;
        hits.retain(|h| h.score >= floor);
    }

    hits.truncate(limit);
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::index::build_anchor_postings;
    use crate::store::TurboStore;
    use crate::types::{Anchor, FileIndexBatch, Language};

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_anchors_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_file(id: u32, path: &str, lang: Language) -> FileMeta {
        FileMeta {
            id: FileId(id),
            path: path.to_string(),
            language: lang,
            content_hash: u64::from(id) + 1,
            modified_unix_secs: 0,
            size_bytes: 128,
        }
    }

    fn make_sym(id: u32, file_id: u32, qname: &str, kind: SymbolKind, line: u32) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(file_id),
            name: qname.rsplit("::").next().unwrap_or(qname).to_string(),
            qualified_name: qname.to_string(),
            kind,
            start_line: line,
            end_line: line + 10,
            start_byte: 0,
            end_byte: 100,
            signature: format!("fn {qname}()"),
            docstring: String::new(),
            is_test: false,
            is_public: true,
        }
    }

    fn build_store(
        label: &str,
        batches: Vec<(FileMeta, Vec<Symbol>, Vec<Anchor>)>,
    ) -> (TempDirGuard, TurboStore, HashMap<FileId, FileMeta>) {
        let dir = unique_temp_dir(label);
        let mut store = TurboStore::open(&dir).unwrap();
        let mut files = HashMap::new();
        for (meta, symbols, anchors) in batches {
            let ap = build_anchor_postings(&anchors);
            files.insert(meta.id, meta.clone());
            store
                .upsert_file_index(FileIndexBatch {
                    file: meta,
                    symbols,
                    anchors,
                    symbol_postings: Vec::new(),
                    trigram_postings: Vec::new(),
                    anchor_postings: ap,
                })
                .unwrap();
        }
        (TempDirGuard(dir), store, files)
    }

    #[test]
    fn disambiguates_duplicate_ui_text_across_components() {
        let (_g, store, files) = build_store(
            "dup_ui",
            vec![
                (
                    make_file(0, "web/BillingSummaryCard.tsx", Language::TypeScript),
                    vec![make_sym(
                        1,
                        0,
                        "BillingSummaryCard",
                        SymbolKind::Component,
                        5,
                    )],
                    vec![Anchor {
                        id: AnchorId(10),
                        file_id: FileId(0),
                        owner: AnchorOwner::Symbol(SymbolId(1)),
                        scope: AnchorScope::UiText,
                        text: "Total Revenue".to_string(),
                        line: 12,
                    }],
                ),
                (
                    make_file(1, "web/RevenueChart.tsx", Language::TypeScript),
                    vec![make_sym(2, 1, "RevenueChart", SymbolKind::Component, 2)],
                    vec![Anchor {
                        id: AnchorId(11),
                        file_id: FileId(1),
                        owner: AnchorOwner::Symbol(SymbolId(2)),
                        scope: AnchorScope::UiText,
                        text: "Total Revenue".to_string(),
                        line: 18,
                    }],
                ),
            ],
        );

        let hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "Total Revenue",
                limit: 10,
                scope: Some(AnchorScope::UiText),
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].file_path, "web/BillingSummaryCard.tsx");
        assert_eq!(hits[0].line, 12);
        assert_eq!(
            hits[0].owner,
            ResolvedAnchorOwner::Symbol {
                symbol_id: SymbolId(1),
                qualified_name: "BillingSummaryCard".to_string(),
                kind: SymbolKind::Component,
                start_line: 5,
                end_line: 15,
            }
        );
        assert_eq!(hits[1].file_path, "web/RevenueChart.tsx");
        assert_eq!(hits[1].line, 18);
        assert_eq!(
            hits[1].owner,
            ResolvedAnchorOwner::Symbol {
                symbol_id: SymbolId(2),
                qualified_name: "RevenueChart".to_string(),
                kind: SymbolKind::Component,
                start_line: 2,
                end_line: 12,
            }
        );
    }

    #[test]
    fn ranks_exact_above_phrase_above_partial_token() {
        let (_g, store, files) = build_store(
            "ranking",
            vec![(
                make_file(0, "src/ui.tsx", Language::TypeScript),
                Vec::new(),
                vec![
                    Anchor {
                        id: AnchorId(1),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("span".to_string()),
                        scope: AnchorScope::UiText,
                        text: "Revenue total overview".to_string(),
                        line: 1,
                    },
                    Anchor {
                        id: AnchorId(2),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("h2".to_string()),
                        scope: AnchorScope::UiText,
                        text: "Monthly Total Revenue Summary".to_string(),
                        line: 2,
                    },
                    Anchor {
                        id: AnchorId(3),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("h1".to_string()),
                        scope: AnchorScope::UiText,
                        text: "Total Revenue".to_string(),
                        line: 3,
                    },
                ],
            )],
        );

        let hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "total revenue",
                limit: 10,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].anchor_id, AnchorId(3));
        assert_eq!(hits[1].anchor_id, AnchorId(2));
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn supports_short_label_fallback_and_unicode() {
        let (_g, store, files) = build_store(
            "short_unicode",
            vec![(
                make_file(0, "web/modal.tsx", Language::TypeScript),
                Vec::new(),
                vec![
                    Anchor {
                        id: AnchorId(1),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("button".to_string()),
                        scope: AnchorScope::UiText,
                        text: "OK".to_string(),
                        line: 4,
                    },
                    Anchor {
                        id: AnchorId(2),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("p".to_string()),
                        scope: AnchorScope::UiText,
                        text: "Café Réseau".to_string(),
                        line: 8,
                    },
                ],
            )],
        );

        let ok_hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "OK",
                limit: 10,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(ok_hits.len(), 1);
        assert_eq!(ok_hits[0].text, "OK");

        let uni_hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "café",
                limit: 10,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(uni_hits.len(), 1);
        assert_eq!(uni_hits[0].text, "Café Réseau");
    }

    #[test]
    fn filters_by_scope_and_path_prefix_and_handles_edge_cases() {
        let (_g, store, files) = build_store(
            "filters",
            vec![
                (
                    make_file(0, "api/routes.rs", Language::Rust),
                    Vec::new(),
                    vec![
                        Anchor {
                            id: AnchorId(1),
                            file_id: FileId(0),
                            owner: AnchorOwner::Structural("module".to_string()),
                            scope: AnchorScope::Route,
                            text: "/api/billing".to_string(),
                            line: 10,
                        },
                        Anchor {
                            id: AnchorId(2),
                            file_id: FileId(0),
                            owner: AnchorOwner::Structural("module".to_string()),
                            scope: AnchorScope::ConfigEnv,
                            text: "BILLING_SECRET".to_string(),
                            line: 20,
                        },
                    ],
                ),
                (
                    make_file(1, "web/errors.ts", Language::TypeScript),
                    Vec::new(),
                    vec![Anchor {
                        id: AnchorId(3),
                        file_id: FileId(1),
                        owner: AnchorOwner::Structural("module".to_string()),
                        scope: AnchorScope::ErrorMsg,
                        text: "billing request failed".to_string(),
                        line: 5,
                    }],
                ),
            ],
        );

        let routes = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "billing",
                limit: 10,
                scope: Some(AnchorScope::Route),
                path_prefix: Some("./api/"),
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].anchor_id, AnchorId(1));

        let errs = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "billing",
                limit: 10,
                scope: Some(AnchorScope::ErrorMsg),
                path_prefix: Some("web/"),
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].anchor_id, AnchorId(3));

        for empty_q in ["", "   ", "---///"] {
            let res = search_anchored(
                &store,
                &files,
                &HashMap::new(),
                &AnchorSearchQuery {
                    query: empty_q,
                    limit: 10,
                    scope: None,
                    path_prefix: None,
                    include_tests: true,
                },
            )
            .unwrap();
            assert!(res.is_empty());
        }

        let missing = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "nonexistent_term_xyz",
                limit: 0,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert!(missing.is_empty());

        let capped = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "billing",
                limit: 0,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(capped.len(), 1);
    }

    #[test]
    fn config_env_delimiter_cue_filters_token_only_false_positives() {
        let (_g, store, files) = build_store(
            "config_env_cue",
            vec![
                (
                    make_file(0, "Cargo.toml", Language::Toml),
                    Vec::new(),
                    vec![Anchor {
                        id: AnchorId(1),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("package".to_string()),
                        scope: AnchorScope::ConfigEnv,
                        text: "package.name = setu".to_string(),
                        line: 1,
                    }],
                ),
                (
                    make_file(1, "src/main.rs", Language::Rust),
                    Vec::new(),
                    vec![Anchor {
                        id: AnchorId(2),
                        file_id: FileId(1),
                        owner: AnchorOwner::Structural("module".to_string()),
                        scope: AnchorScope::ConfigEnv,
                        text: "SETU_CACHE_DIR".to_string(),
                        line: 10,
                    }],
                ),
            ],
        );

        let hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "SETU_",
                limit: 10,
                scope: Some(AnchorScope::ConfigEnv),
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "SETU_CACHE_DIR");
    }

    #[test]
    fn missing_symbol_owner_falls_back_to_unknown_structural() {
        let (_g, store, files) = build_store(
            "missing_owner",
            vec![(
                make_file(0, "src/orphan.rs", Language::Rust),
                Vec::new(),
                vec![Anchor {
                    id: AnchorId(1),
                    file_id: FileId(0),
                    owner: AnchorOwner::Symbol(SymbolId(999)),
                    scope: AnchorScope::ErrorMsg,
                    text: "orphan error".to_string(),
                    line: 3,
                }],
            )],
        );

        let hits = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "orphan error",
                limit: 5,
                scope: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            hits[0].owner,
            ResolvedAnchorOwner::Structural("unknown".to_string())
        );
    }

    #[test]
    fn include_tests_toggle_filters_test_paths_and_test_symbols() {
        let mut test_sym = make_sym(2, 1, "test_billing_err", SymbolKind::Function, 1);
        test_sym.is_test = true;
        let (_g, store, files) = build_store(
            "include_tests",
            vec![
                (
                    make_file(0, "tests/billing_test.rs", Language::Rust),
                    Vec::new(),
                    vec![Anchor {
                        id: AnchorId(1),
                        file_id: FileId(0),
                        owner: AnchorOwner::Structural("module".to_string()),
                        scope: AnchorScope::ErrorMsg,
                        text: "billing timeout occurred".to_string(),
                        line: 4,
                    }],
                ),
                (
                    make_file(1, "src/billing.rs", Language::Rust),
                    vec![make_sym(1, 1, "charge", SymbolKind::Function, 10), test_sym],
                    vec![
                        Anchor {
                            id: AnchorId(2),
                            file_id: FileId(1),
                            owner: AnchorOwner::Symbol(SymbolId(2)),
                            scope: AnchorScope::ErrorMsg,
                            text: "billing timeout in unit test".to_string(),
                            line: 2,
                        },
                        Anchor {
                            id: AnchorId(3),
                            file_id: FileId(1),
                            owner: AnchorOwner::Symbol(SymbolId(1)),
                            scope: AnchorScope::ErrorMsg,
                            text: "billing timeout in prod".to_string(),
                            line: 12,
                        },
                    ],
                ),
            ],
        );

        let all = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "billing timeout",
                limit: 10,
                scope: Some(AnchorScope::ErrorMsg),
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(all.len(), 3);

        let prod_only = search_anchored(
            &store,
            &files,
            &HashMap::new(),
            &AnchorSearchQuery {
                query: "billing timeout",
                limit: 10,
                scope: Some(AnchorScope::ErrorMsg),
                path_prefix: None,
                include_tests: false,
            },
        )
        .unwrap();
        assert_eq!(prod_only.len(), 1);
        assert_eq!(prod_only[0].anchor_id, AnchorId(3));
    }
}
