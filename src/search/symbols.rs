//! Tiered F1 symbol search engine (`search_symbols`).
//!
//! Executes a 4-tier retrieval pipeline designed to stay under the 5 ms p95 latency budget:
//! 1. Tier 1 (`Exact`) via in-RAM `PrefixIndex::exact_matches`
//! 2. Tier 2 (`Prefix`) via in-RAM `PrefixIndex::prefix_matches`
//! 3. Tier 3 (`FullText`) via inverted postings with BM25F field weighting and coverage bonus
//! 4. Tier 4 (`Trigram`) fallback when candidates are scarce or a query token has no postings
//!
//! Candidates are pre-ranked before calling `store.get_symbol()` so hot tokens with tens of
//! thousands of postings never trigger unbounded hydration.

use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::index::{
    FIELD_DOCSTRING, FIELD_NAME, FIELD_PATH, FIELD_SIGNATURE, extract_trigrams, tokenize_identifier,
};
use crate::traits::StorageEngine;
use crate::types::{FileId, FileMeta, Language, Symbol, SymbolId, SymbolKind};

use super::prefix::PrefixIndex;

const MAX_EXACT_CANDIDATES: usize = 128;
const MAX_PREFIX_CANDIDATES: usize = 256;
const MAX_TRIGRAM_CANDIDATES: usize = 256;
const MIN_LIMIT: usize = 1;
const MAX_LIMIT: usize = 50;

/// Highest retrieval tier that matched a candidate symbol.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MatchTier {
    Trigram = 0,
    FullText = 1,
    Prefix = 2,
    Exact = 3,
}

/// Parameters controlling a `search_symbols` query.
#[derive(Clone, Debug)]
pub(crate) struct SymbolSearchQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) limit: usize,
    pub(crate) kind: Option<SymbolKind>,
    pub(crate) language: Option<Language>,
    pub(crate) path_prefix: Option<&'a str>,
    pub(crate) include_tests: bool,
}

/// Ranked symbol search result returned by `search_symbols`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SymbolHit {
    pub(crate) symbol_id: SymbolId,
    pub(crate) name: String,
    pub(crate) qualified_name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) file_path: String,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) signature: String,
    pub(crate) is_test: bool,
    pub(crate) score: f32,
    pub(crate) match_tier: MatchTier,
}

#[derive(Copy, Clone, Debug)]
struct CandidateAccum {
    tier: MatchTier,
    bm25f_score: f32,
    matched_tokens: usize,
}

/// Normalizes a user-supplied path prefix by replacing `\` with `/` and stripping leading `./`
/// and `/`.
pub(crate) fn normalize_path_prefix(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.trim_start_matches('/').to_string()
}

fn tier_bonus(tier: MatchTier) -> f32 {
    match tier {
        MatchTier::Exact => 100.0,
        MatchTier::Prefix => 40.0,
        MatchTier::FullText => 0.0,
        MatchTier::Trigram => 20.0,
    }
}

fn field_weight(mask: u8) -> f32 {
    let mut max_w = 0.0_f32;
    let mut fields = 0_u32;
    if mask & FIELD_NAME != 0 {
        max_w = max_w.max(4.0);
        fields += 1;
    }
    if mask & FIELD_PATH != 0 {
        max_w = max_w.max(2.0);
        fields += 1;
    }
    if mask & FIELD_SIGNATURE != 0 {
        max_w = max_w.max(1.5);
        fields += 1;
    }
    if mask & FIELD_DOCSTRING != 0 {
        max_w = max_w.max(1.0);
        fields += 1;
    }
    if fields == 0 {
        return 1.0;
    }
    max_w + 0.25 * (fields - 1) as f32
}

fn merge_tier(map: &mut HashMap<SymbolId, CandidateAccum>, id: SymbolId, tier: MatchTier) {
    let entry = map.entry(id).or_insert(CandidateAccum {
        tier,
        bm25f_score: 0.0,
        matched_tokens: 0,
    });
    if tier > entry.tier {
        entry.tier = tier;
    }
}

fn intersect_sorted_slices(lists: &[Vec<SymbolId>], cap: usize) -> Vec<SymbolId> {
    let Some(first) = lists.first() else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(first.len().min(cap));
    for &id in first {
        if lists[1..].iter().all(|l| l.binary_search(&id).is_ok()) {
            out.push(id);
            if out.len() >= cap {
                break;
            }
        }
    }
    out
}

fn trigram_candidates<S: StorageEngine>(store: &S, trimmed: &str) -> Result<Vec<SymbolId>> {
    let trigrams = extract_trigrams(trimmed);
    if trigrams.is_empty() {
        return Ok(Vec::new());
    }

    let mut lists: Vec<Vec<SymbolId>> = Vec::with_capacity(trigrams.len());
    for tri in trigrams {
        let mut postings = store.get_trigram_postings(tri)?;
        postings.sort_unstable();
        postings.dedup();
        lists.push(postings);
    }

    lists.sort_by_key(Vec::len);

    // Full intersection only succeeds when every trigram posting list is non-empty.
    if lists.first().is_some_and(|l| !l.is_empty()) {
        let exact = intersect_sorted_slices(&lists, MAX_TRIGRAM_CANDIDATES);
        if !exact.is_empty() {
            return Ok(exact);
        }
    }

    // Fallback: symbols matching at least ceil(len * 2 / 3) trigrams.
    if lists.len() < 2 {
        return Ok(Vec::new());
    }
    let threshold = (lists.len() * 2).div_ceil(3);
    let mut counts: HashMap<SymbolId, usize> = HashMap::new();
    for list in &lists {
        for &id in list {
            *counts.entry(id).or_insert(0) += 1;
        }
    }

    let mut ranked: Vec<(SymbolId, usize)> = counts
        .into_iter()
        .filter(|(_, count)| *count >= threshold)
        .collect();
    ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked.truncate(MAX_TRIGRAM_CANDIDATES);
    Ok(ranked.into_iter().map(|(id, _)| id).collect())
}

fn matches_substring(sym: &Symbol, query_lower: &str) -> bool {
    sym.name.to_lowercase().contains(query_lower)
        || sym.qualified_name.to_lowercase().contains(query_lower)
        || sym.signature.to_lowercase().contains(query_lower)
}

/// Runs the tiered F1 symbol search pipeline against `store` and `prefix_index`.
///
/// `files` and `file_centrality` provide cached file metadata and centrality scores (missing
/// centrality defaults to `0.0`). Returns results sorted deterministically by score descending,
/// then file path, start line, and symbol ID ascending.
pub(crate) fn search_symbols<S: StorageEngine>(
    store: &S,
    prefix_index: &PrefixIndex,
    files: &HashMap<FileId, FileMeta>,
    file_centrality: &HashMap<FileId, f32>,
    req: &SymbolSearchQuery<'_>,
) -> Result<Vec<SymbolHit>> {
    let trimmed = req.query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let limit = req.limit.clamp(MIN_LIMIT, MAX_LIMIT);
    let query_lower = trimmed.to_lowercase();
    let norm_prefix = req.path_prefix.map(normalize_path_prefix);

    let mut unique_tokens = Vec::new();
    let mut seen_tok = HashSet::new();
    for tok in tokenize_identifier(trimmed) {
        if seen_tok.insert(tok.clone()) {
            unique_tokens.push(tok);
        }
    }

    let mut candidates: HashMap<SymbolId, CandidateAccum> = HashMap::new();

    // Tier 1: Exact name or qualified_name match.
    for id in prefix_index.exact_matches(&query_lower, MAX_EXACT_CANDIDATES) {
        merge_tier(&mut candidates, id, MatchTier::Exact);
    }

    // Tier 2: Prefix match.
    for id in prefix_index.prefix_matches(&query_lower, MAX_PREFIX_CANDIDATES) {
        merge_tier(&mut candidates, id, MatchTier::Prefix);
    }

    // Tier 3: Inverted BM25F.
    let n = prefix_index.total_symbols().max(1) as f32;
    let mut any_token_empty = false;
    for tok in &unique_tokens {
        let postings = store.get_symbol_postings(tok)?;
        if postings.is_empty() {
            any_token_empty = true;
            continue;
        }
        let df = postings.len() as f32;
        let idf = (((n - df + 0.5) / (df + 0.5)).max(0.0) + 1.0).ln();

        for p in postings {
            let tf = f32::from(p.term_freq);
            let tf_sat = tf / (tf + 1.2);
            let score = idf * tf_sat * field_weight(p.field_mask);
            let entry = candidates.entry(p.symbol_id).or_insert(CandidateAccum {
                tier: MatchTier::FullText,
                bm25f_score: 0.0,
                matched_tokens: 0,
            });
            entry.bm25f_score += score;
            entry.matched_tokens = entry.matched_tokens.saturating_add(1);
        }
    }

    if !unique_tokens.is_empty() {
        let total_q = unique_tokens.len() as f32;
        for accum in candidates.values_mut() {
            if accum.matched_tokens > 0 {
                let coverage = 1.0 + 0.5 * (accum.matched_tokens as f32 / total_q);
                accum.bm25f_score *= coverage;
            }
        }
    }

    // Tier 4: Trigram substring fallback when candidates are scarce or any token missed.
    if trimmed.len() >= 3 && (candidates.len() < limit || any_token_empty) {
        for id in trigram_candidates(store, trimmed)? {
            merge_tier(&mut candidates, id, MatchTier::Trigram);
        }
    }

    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    // Pre-rank candidates before hydrating from storage.
    let mut ranked_ids: Vec<(SymbolId, CandidateAccum, f32)> = candidates
        .into_iter()
        .map(|(id, accum)| {
            let pre = tier_bonus(accum.tier) + accum.bm25f_score;
            (id, accum, if pre.is_finite() { pre } else { 0.0 })
        })
        .collect();
    ranked_ids.sort_unstable_by(|a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));

    let base_cap = (limit * 12).max(96);
    let max_hydrate = (base_cap * 4).min(ranked_ids.len());
    let mut hydrated_count = 0usize;
    let mut hits: Vec<SymbolHit> = Vec::with_capacity(limit);

    while hydrated_count < max_hydrate && hits.len() < limit {
        let next_end = (hydrated_count + base_cap).min(max_hydrate);
        for &(sym_id, accum, _) in &ranked_ids[hydrated_count..next_end] {
            let Some(sym) = store.get_symbol(sym_id)? else {
                continue;
            };
            if accum.tier == MatchTier::Trigram && !matches_substring(&sym, &query_lower) {
                continue;
            }
            if !req.include_tests && sym.is_test {
                continue;
            }
            if let Some(kind) = req.kind
                && sym.kind != kind
            {
                continue;
            }
            let Some(file) = files.get(&sym.file_id) else {
                continue;
            };
            if let Some(lang) = req.language
                && file.language != lang
            {
                continue;
            }
            if let Some(ref prefix) = norm_prefix
                && !prefix.is_empty()
                && !file.path.starts_with(prefix.as_str())
            {
                continue;
            }

            let mut raw = tier_bonus(accum.tier) + accum.bm25f_score;
            if accum.tier == MatchTier::Prefix {
                // Favor symbols whose own name starts with the prefix over methods whose
                // enclosing type name happens to share the prefix.
                if sym.name.to_lowercase().starts_with(&query_lower) {
                    raw += 15.0;
                }
            }
            let cent = file_centrality.get(&sym.file_id).copied().unwrap_or(0.0);
            raw *= 1.0 + 0.35 * cent.clamp(0.0, 1.0);
            if sym.is_test {
                raw *= 0.35;
            } else if sym.is_public {
                raw *= 1.05;
            }
            let score = if raw.is_finite() { raw } else { 0.0 };

            hits.push(SymbolHit {
                symbol_id: sym.id,
                name: sym.name,
                qualified_name: sym.qualified_name,
                kind: sym.kind,
                file_path: file.path.clone(),
                start_line: sym.start_line,
                end_line: sym.end_line,
                signature: sym.signature,
                is_test: sym.is_test,
                score,
                match_tier: accum.tier,
            });
        }
        hydrated_count = next_end;
        // Stop once we have at least `limit` hits from the initial window; if we haven't
        // finished filtering, the loop continues to the next window.
        if hits.len() >= limit {
            break;
        }
    }

    hits.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then(a.start_line.cmp(&b.start_line))
            .then(a.symbol_id.cmp(&b.symbol_id))
    });

    // Prune low-confidence tail noise when strong Exact or Prefix matches exist.
    if let Some(top_score) = hits.first().map(|h| h.score) {
        let has_exact = hits.iter().any(|h| h.match_tier == MatchTier::Exact);
        let has_prefix = hits.iter().any(|h| h.match_tier == MatchTier::Prefix);
        if has_exact {
            let floor = top_score * 0.30;
            hits.retain(|h| {
                h.match_tier == MatchTier::Exact
                    || (h.match_tier == MatchTier::Prefix && h.score >= floor)
            });
        } else if has_prefix {
            let floor = top_score * 0.20;
            hits.retain(|h| h.match_tier == MatchTier::Prefix || h.score >= floor);
        }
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
    use crate::index::build_symbol_postings;
    use crate::store::TurboStore;
    use crate::types::FileIndexBatch;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_symbols_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct TestFixture {
        dir: PathBuf,
        store: TurboStore,
        prefix: PrefixIndex,
        files: HashMap<FileId, FileMeta>,
        centrality: HashMap<FileId, f32>,
    }

    impl Drop for TestFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn make_sym(
        id: u32,
        file_id: u32,
        name: &str,
        kind: SymbolKind,
        doc: &str,
        is_test: bool,
        is_public: bool,
    ) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(file_id),
            name: name.to_string(),
            qualified_name: format!("m::{name}"),
            kind,
            start_line: id,
            end_line: id + 2,
            start_byte: 0,
            end_byte: 40,
            signature: format!("fn {name}()"),
            docstring: doc.to_string(),
            is_test,
            is_public,
        }
    }

    fn build_fixture(
        label: &str,
        entries: Vec<(FileMeta, Vec<Symbol>)>,
        centrality: HashMap<FileId, f32>,
    ) -> TestFixture {
        let dir = unique_temp_dir(label);
        let mut store = TurboStore::open(&dir).unwrap();
        let mut files = HashMap::new();
        for (meta, syms) in entries {
            let (sp, tri) = build_symbol_postings(&meta.path, &syms);
            files.insert(meta.id, meta.clone());
            store
                .upsert_file_index(FileIndexBatch {
                    file: meta,
                    symbols: syms,
                    anchors: Vec::new(),
                    symbol_postings: sp,
                    trigram_postings: tri,
                    anchor_postings: Vec::new(),
                })
                .unwrap();
        }
        let prefix = PrefixIndex::build_from_store(&store).unwrap();
        TestFixture {
            dir,
            store,
            prefix,
            files,
            centrality,
        }
    }

    fn file(id: u32, path: &str, lang: Language) -> FileMeta {
        FileMeta {
            id: FileId(id),
            path: path.to_string(),
            language: lang,
            content_hash: u64::from(id) + 1,
            modified_unix_secs: 0,
            size_bytes: 100,
        }
    }

    #[test]
    fn tier_ordering_exact_beats_prefix_beats_bm25f_beats_trigram() {
        let f = build_fixture(
            "tiers",
            vec![(
                file(0, "src/auth.rs", Language::Rust),
                vec![
                    make_sym(1, 0, "token", SymbolKind::Function, "", false, true),
                    make_sym(2, 0, "token_verify", SymbolKind::Function, "", false, true),
                    make_sym(
                        3,
                        0,
                        "refresh_auth",
                        SymbolKind::Function,
                        "handles token rotation",
                        false,
                        true,
                    ),
                    make_sym(4, 0, "xyz_tok_end", SymbolKind::Function, "", false, true),
                ],
            )],
            HashMap::new(),
        );

        let hits = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "token",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();

        assert_eq!(hits[0].name, "token");
        assert_eq!(hits[0].match_tier, MatchTier::Exact);
        assert_eq!(hits[1].name, "token_verify");
        assert_eq!(hits[1].match_tier, MatchTier::Prefix);
        // Weak FullText tail hit is pruned when an Exact match exists.
        assert_eq!(hits.len(), 2);

        let nl_hits = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "token rotation",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert!(nl_hits.iter().any(|h| h.name == "refresh_auth"));

        let tri_hits = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "ken_ver",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(tri_hits.len(), 1);
        assert_eq!(tri_hits[0].name, "token_verify");
        assert_eq!(tri_hits[0].match_tier, MatchTier::Trigram);
    }

    #[test]
    fn field_weighting_name_outranks_docstring() {
        let f = build_fixture(
            "fields",
            vec![(
                file(0, "src/lib.rs", Language::Rust),
                vec![
                    make_sym(
                        1,
                        0,
                        "helper_a",
                        SymbolKind::Function,
                        "mentions zebra once",
                        false,
                        true,
                    ),
                    make_sym(2, 0, "run_zebra_job", SymbolKind::Function, "", false, true),
                ],
            )],
            HashMap::new(),
        );

        let hits = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "zebra",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "run_zebra_job");
        assert!(hits[0].score > hits[1].score);
    }

    #[test]
    fn centrality_boost_and_test_penalty_and_filter() {
        let mut centrality = HashMap::new();
        centrality.insert(FileId(0), 1.0_f32);
        centrality.insert(FileId(1), 0.0_f32);

        let f = build_fixture(
            "cent_test",
            vec![
                (
                    file(0, "src/hub.rs", Language::Rust),
                    vec![make_sym(
                        1,
                        0,
                        "verify_token",
                        SymbolKind::Function,
                        "",
                        false,
                        true,
                    )],
                ),
                (
                    file(1, "src/leaf.rs", Language::Rust),
                    vec![
                        make_sym(2, 1, "verify_token", SymbolKind::Function, "", false, true),
                        make_sym(
                            3,
                            1,
                            "test_verify_token",
                            SymbolKind::Function,
                            "",
                            true,
                            false,
                        ),
                    ],
                ),
            ],
            centrality,
        );

        let hits = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "verify_token",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        // Exact matches are ordered by centrality; weak FullText test padding is pruned.
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].file_path, "src/hub.rs");
        assert_eq!(hits[1].file_path, "src/leaf.rs");

        let exact_test = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "test_verify_token",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(exact_test.len(), 1);
        assert_eq!(exact_test[0].name, "test_verify_token");
        assert!(exact_test[0].is_test);

        let no_tests = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "test_verify_token",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: false,
            },
        )
        .unwrap();
        assert!(no_tests.iter().all(|h| !h.is_test));
    }

    #[test]
    fn filters_kind_language_path_and_edge_cases() {
        let f = build_fixture(
            "filters",
            vec![
                (
                    file(0, "src/core.rs", Language::Rust),
                    vec![
                        make_sym(1, 0, "Config", SymbolKind::Struct, "", false, true),
                        make_sym(2, 0, "config_load", SymbolKind::Function, "", false, true),
                    ],
                ),
                (
                    file(1, "web/config.ts", Language::TypeScript),
                    vec![make_sym(
                        3,
                        1,
                        "Config",
                        SymbolKind::Interface,
                        "",
                        false,
                        true,
                    )],
                ),
            ],
            HashMap::new(),
        );

        let by_kind = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "config",
                limit: 10,
                kind: Some(SymbolKind::Struct),
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(by_kind.len(), 1);
        assert_eq!(by_kind[0].symbol_id, SymbolId(1));

        let by_lang = search_symbols(
            &f.store,
            &f.prefix,
            &f.files,
            &f.centrality,
            &SymbolSearchQuery {
                query: "config",
                limit: 10,
                kind: None,
                language: Some(Language::TypeScript),
                path_prefix: Some("./web/"),
                include_tests: true,
            },
        )
        .unwrap();
        assert_eq!(by_lang.len(), 1);
        assert_eq!(by_lang[0].symbol_id, SymbolId(3));

        // Edge cases: empty, whitespace, punctuation, 1-char, 2-char, Unicode, limit = 0.
        for empty_q in ["", "   ", "---:::"] {
            let res = search_symbols(
                &f.store,
                &f.prefix,
                &f.files,
                &f.centrality,
                &SymbolSearchQuery {
                    query: empty_q,
                    limit: 10,
                    kind: None,
                    language: None,
                    path_prefix: None,
                    include_tests: true,
                },
            )
            .unwrap();
            assert!(res.is_empty());
        }

        for short_q in ["c", "co", "café"] {
            let res = search_symbols(
                &f.store,
                &f.prefix,
                &f.files,
                &f.centrality,
                &SymbolSearchQuery {
                    query: short_q,
                    limit: 0,
                    kind: None,
                    language: None,
                    path_prefix: None,
                    include_tests: true,
                },
            )
            .unwrap();
            assert!(res.len() <= 1);
        }
    }

    #[test]
    fn trigram_rejects_false_positive_collision() {
        let dir = unique_temp_dir("tri_fp");
        let mut store = TurboStore::open(&dir).unwrap();
        let meta = file(0, "src/fp.rs", Language::Rust);
        let sym = make_sym(1, 0, "abc_xyz_def", SymbolKind::Function, "", false, true);
        let mut files = HashMap::new();
        files.insert(meta.id, meta.clone());

        // Populate only trigram postings (no inverted token postings) so Tier 4 handles lookup.
        let (_, tri) = build_symbol_postings(&meta.path, std::slice::from_ref(&sym));
        store
            .upsert_file_index(FileIndexBatch {
                file: meta,
                symbols: vec![sym],
                anchors: Vec::new(),
                symbol_postings: Vec::new(),
                trigram_postings: tri,
                anchor_postings: Vec::new(),
            })
            .unwrap();
        let prefix = PrefixIndex::build_from_store(&store).unwrap();

        // Shares "abc" and "def" trigrams with "abc_xyz_def", but is not a substring of it.
        let res = search_symbols(
            &store,
            &prefix,
            &files,
            &HashMap::new(),
            &SymbolSearchQuery {
                query: "abc_def",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            },
        )
        .unwrap();
        assert!(res.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
