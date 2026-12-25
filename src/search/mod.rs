//! F1 query engine combining an in-RAM prefix index, tiered symbol search, and centrality-ranked
//! repository skeleton generation.
//!
//! `SearchEngine` caches `FileId -> FileMeta` and optional file centrality scores in memory so
//! hot queries avoid scanning `list_files()` per request.

mod anchors;
mod prefix;
mod repo_map;
mod symbols;

use std::collections::HashMap;

use crate::error::Result;
use crate::traits::StorageEngine;
use crate::types::{FileId, FileMeta, Symbol, SymbolId};

#[allow(unused_imports)]
pub(crate) use anchors::{AnchorHit, AnchorSearchQuery, ResolvedAnchorOwner};
#[allow(unused_imports)]
pub(crate) use prefix::{PrefixEntry, PrefixIndex};
#[allow(unused_imports)]
pub(crate) use repo_map::{RepoMapRequest, RepoMapResult};
#[allow(unused_imports)]
pub(crate) use symbols::{MatchTier, SymbolHit, SymbolSearchQuery};

/// Warm query facade pairing an in-RAM `PrefixIndex` with cached file metadata and centrality.
pub(crate) struct SearchEngine {
    prefix_index: PrefixIndex,
    files: HashMap<FileId, FileMeta>,
    file_centrality: HashMap<FileId, f32>,
}

impl SearchEngine {
    /// Builds a `SearchEngine` from `store`, loading persisted file centrality scores.
    pub(crate) fn from_store<S: StorageEngine>(store: &S) -> Result<Self> {
        let centrality: HashMap<FileId, f32> = store.get_centrality()?.into_iter().collect();
        Self::from_store_with_centrality(store, centrality)
    }

    /// Builds a `SearchEngine` from `store`, seeding file centrality weights from `centrality`.
    pub(crate) fn from_store_with_centrality<S: StorageEngine>(
        store: &S,
        file_centrality: HashMap<FileId, f32>,
    ) -> Result<Self> {
        let prefix_index = PrefixIndex::build_from_store(store)?;
        let files = store.list_files()?.into_iter().map(|f| (f.id, f)).collect();
        Ok(Self {
            prefix_index,
            files,
            file_centrality,
        })
    }

    /// Executes a tiered F1 symbol search against `store`.
    pub(crate) fn search_symbols<S: StorageEngine>(
        &self,
        store: &S,
        req: &SymbolSearchQuery<'_>,
    ) -> Result<Vec<SymbolHit>> {
        symbols::search_symbols(
            store,
            &self.prefix_index,
            &self.files,
            &self.file_centrality,
            req,
        )
    }

    /// Executes an AST-scoped anchor search against `store`.
    pub(crate) fn search_anchored<S: StorageEngine>(
        &self,
        store: &S,
        req: &AnchorSearchQuery<'_>,
    ) -> Result<Vec<AnchorHit>> {
        anchors::search_anchored(store, &self.files, &self.file_centrality, req)
    }

    /// Renders a centrality-ranked AST skeleton within `req.max_tokens`.
    pub(crate) fn get_repo_map<S: StorageEngine>(
        &self,
        store: &S,
        req: &RepoMapRequest<'_>,
    ) -> Result<RepoMapResult> {
        repo_map::get_repo_map(store, &self.files, &self.file_centrality, req)
    }

    /// Incrementally updates the in-RAM prefix index and cached file metadata for a single
    /// re-indexed file.
    pub(crate) fn update_file_symbols(
        &mut self,
        file: FileMeta,
        old_symbol_ids: &[SymbolId],
        new_symbols: &[Symbol],
    ) {
        self.prefix_index
            .upsert_file_symbols(old_symbol_ids, new_symbols);
        self.files.insert(file.id, file);
    }

    /// Incrementally removes a deleted file and its symbols from the in-RAM prefix index and
    /// cached metadata/centrality maps.
    pub(crate) fn remove_file(&mut self, file_id: FileId, old_symbol_ids: &[SymbolId]) {
        self.prefix_index.upsert_file_symbols(old_symbol_ids, &[]);
        self.files.remove(&file_id);
        self.file_centrality.remove(&file_id);
    }

    /// Returns a reference to the underlying in-RAM prefix index.
    #[allow(dead_code)]
    pub(crate) fn prefix_index(&self) -> &PrefixIndex {
        &self.prefix_index
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::extract;
    use crate::index;
    use crate::io;
    use crate::store::TurboStore;
    use crate::types::{
        Anchor, AnchorId, AnchorOwner, AnchorScope, FileIndexBatch, RawAnchorOwner,
    };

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
        let dir = std::env::temp_dir().join(format!("setu_search_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn generate_stress_repo(root: &Path) {
        let rs_dir = root.join("src");
        let ts_dir = root.join("web");
        let py_dir = root.join("py");
        let html_dir = root.join("templates");
        fs::create_dir_all(&rs_dir).unwrap();
        fs::create_dir_all(&ts_dir).unwrap();
        fs::create_dir_all(&py_dir).unwrap();
        fs::create_dir_all(&html_dir).unwrap();

        let hot = ["handler", "config", "render", "parse"];

        for i in 0..800usize {
            let mut s = String::with_capacity(1024);
            let hub = i % 16;
            if i >= 16 {
                s.push_str(&format!("use crate::mod_{hub}::handler_{hub};\n\n"));
            }
            for k in 0..12usize {
                let h = hot[(i + k) % hot.len()];
                s.push_str(&format!(
                    "/// Doc for {h} item {k} in module {i}.\n\
                     pub fn {h}_{i}_{k}(input: &str) -> Result<usize, &'static str> {{\n\
                     \x20   let _cfg = std::env::var(\"APP_ENV_{i}\");\n\
                     \x20   if input.is_empty() {{ bail!(\"invalid config error_{i}_{k}\"); }}\n\
                     \x20   Ok(input.len() + {k})\n\
                     }}\n"
                ));
            }
            fs::write(rs_dir.join(format!("mod_{i}.rs")), s).unwrap();
        }

        for i in 0..500usize {
            let mut s = String::with_capacity(1024);
            let hub = i % 10;
            if i >= 10 {
                s.push_str(&format!(
                    "import {{ render_{hub} }} from './comp_{hub}';\n\n"
                ));
            }
            for k in 0..10usize {
                let h = hot[(i + k) % hot.len()];
                s.push_str(&format!(
                    "/** Render component {h} {k} for view {i} */\n\
                     export function {h}_{i}_{k}(props: {{ label: string }}) {{\n\
                     \x20 return <div aria-label=\"Route {i} {k}\">{{props.label}} ui_{i}_{k}</div>;\n\
                     }}\n"
                ));
            }
            fs::write(ts_dir.join(format!("comp_{i}.tsx")), s).unwrap();
        }

        for i in 0..400usize {
            let mut s = String::with_capacity(1024);
            let hub = i % 8;
            if i >= 8 {
                s.push_str(&format!("from svc_{hub} import config_{hub}\n\n"));
            }
            for k in 0..10usize {
                let h = hot[(i + k) % hot.len()];
                s.push_str(&format!(
                    "def {h}_{i}_{k}(payload):\n\
                     \x20   \"\"\"Handle {h} step {k} in service {i}.\"\"\"\n\
                     \x20   msg = \"error processing route_{i}_{k}\"\n\
                     \x20   return msg if not payload else payload\n\n"
                ));
            }
            fs::write(py_dir.join(format!("svc_{i}.py")), s).unwrap();
        }

        for i in 0..300usize {
            let mut s = String::with_capacity(512);
            s.push_str("<!DOCTYPE html><html><body>\n");
            for k in 0..4usize {
                let h = hot[(i + k) % hot.len()];
                s.push_str(&format!(
                    "<section id=\"{h}_{i}_{k}\"><h2>Heading {h} {i} {k}</h2><p>Content page_{i}_{k}</p></section>\n"
                ));
            }
            s.push_str("</body></html>\n");
            fs::write(html_dir.join(format!("page_{i}.html")), s).unwrap();
        }
    }

    #[test]
    #[ignore]
    fn query_latency_2000_files() {
        let root_guard = TempDirGuard(unique_temp_dir("q2k_repo"));
        let store_guard = TempDirGuard(unique_temp_dir("q2k_db"));
        generate_stress_repo(&root_guard.0);

        let discovered = io::walk_repo(&root_guard.0).unwrap();
        assert_eq!(discovered.len(), 2_000);

        let mut inputs = Vec::with_capacity(discovered.len());
        let mut hashes = Vec::with_capacity(discovered.len());
        for f in &discovered {
            let bytes = io::read_source_file(&f.abs_path, io::MAX_FILE_BYTES)
                .unwrap()
                .unwrap();
            let h = io::hash_content(&bytes);
            let lang = io::detect_language(&f.abs_path);
            inputs.push((lang, f.rel_path.clone(), bytes));
            hashes.push(h);
        }

        let extracted = extract::extract_batch_parallel(&inputs);
        let mut next_sym_id = 0u32;
        let mut next_anc_id = 0u32;
        let mut store_batches = Vec::with_capacity(extracted.len());
        let mut import_storage: Vec<(FileId, String, Vec<String>)> =
            Vec::with_capacity(extracted.len());

        for (i, ((lang, rel_path, bytes), res)) in inputs.iter().zip(extracted).enumerate() {
            let file_id = FileId(i as u32);
            let ext = res.unwrap();
            let mut symbols = Vec::with_capacity(ext.symbols.len());
            for raw in ext.symbols {
                let id = SymbolId(next_sym_id);
                next_sym_id += 1;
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
            let mut anchors = Vec::with_capacity(ext.anchors.len());
            for raw in ext.anchors {
                let id = AnchorId(next_anc_id);
                next_anc_id += 1;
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
            let (sp, tri) = index::build_symbol_postings(rel_path, &symbols);
            let ap = index::build_anchor_postings(&anchors);
            import_storage.push((file_id, rel_path.clone(), ext.imports));
            store_batches.push(FileIndexBatch {
                file: FileMeta {
                    id: file_id,
                    path: rel_path.clone(),
                    language: *lang,
                    content_hash: hashes[i],
                    modified_unix_secs: 1_700_000_000,
                    size_bytes: bytes.len() as u64,
                },
                symbols,
                anchors,
                symbol_postings: sp,
                trigram_postings: tri,
                anchor_postings: ap,
            });
        }

        let import_inputs: Vec<index::FileImportInput<'_>> = import_storage
            .iter()
            .map(|(fid, path, imports)| index::FileImportInput {
                file_id: *fid,
                rel_path: path,
                imports,
            })
            .collect();
        let centrality = index::compute_file_centrality(&import_inputs);

        let mut store = TurboStore::open_with_estimate(&store_guard.0, discovered.len()).unwrap();
        store.bulk_index(store_batches).unwrap();
        store.flush().unwrap();

        let prefix_t = Instant::now();
        let engine = SearchEngine::from_store_with_centrality(&store, centrality).unwrap();
        let prefix_build_ms = prefix_t.elapsed().as_millis();

        let queries = [
            "handler_42_0",
            "config_100_",
            "handler config",
            "ndler_42",
            "render_15_0",
            "parse_200_",
            "render parse",
            "fig_100_",
        ];
        let mut latencies_us = Vec::with_capacity(100);
        for i in 0..100usize {
            let q = queries[i % queries.len()];
            let t = Instant::now();
            let hits = engine
                .search_symbols(
                    &store,
                    &SymbolSearchQuery {
                        query: q,
                        limit: 10,
                        kind: None,
                        language: None,
                        path_prefix: None,
                        include_tests: true,
                    },
                )
                .unwrap();
            latencies_us.push(t.elapsed().as_micros());
            assert!(!hits.is_empty(), "expected hits for query '{q}'");
        }
        latencies_us.sort_unstable();
        let search_p50_us = latencies_us[50];
        let search_p95_us = latencies_us[95];

        let anchor_queries: [(&str, Option<AnchorScope>); 6] = [
            ("Heading handler", Some(AnchorScope::UiText)),
            ("invalid config", Some(AnchorScope::ErrorMsg)),
            ("APP_ENV_42", Some(AnchorScope::ConfigEnv)),
            ("Content page_12_1", None),
            ("Route 15", Some(AnchorScope::UiText)),
            ("ui_10_0", None),
        ];
        let mut anchor_latencies_us = Vec::with_capacity(100);
        for i in 0..100usize {
            let (q, scope) = anchor_queries[i % anchor_queries.len()];
            let t = Instant::now();
            let hits = engine
                .search_anchored(
                    &store,
                    &AnchorSearchQuery {
                        query: q,
                        limit: 10,
                        scope,
                        path_prefix: None,
                        include_tests: true,
                    },
                )
                .unwrap();
            anchor_latencies_us.push(t.elapsed().as_micros());
            assert!(!hits.is_empty(), "expected anchor hits for query '{q}'");
        }
        anchor_latencies_us.sort_unstable();
        let anchor_p50_us = anchor_latencies_us[50];
        let anchor_p95_us = anchor_latencies_us[95];

        let map_t = Instant::now();
        let map = engine
            .get_repo_map(
                &store,
                &RepoMapRequest {
                    path_prefix: None,
                    max_tokens: 2_000,
                    include_tests: false,
                },
            )
            .unwrap();
        let repo_map_us = map_t.elapsed().as_micros();
        assert!(map.estimated_tokens <= 2_000);
        assert!(map.files_included > 0);

        eprintln!(
            "query_latency_2000_files: symbols={next_sym_id} anchors={next_anc_id}\n\
             \x20 prefix_build_ms={prefix_build_ms}\n\
             \x20 search_p50_us={search_p50_us}\n\
             \x20 search_p95_us={search_p95_us}\n\
             \x20 anchor_p50_us={anchor_p50_us}\n\
             \x20 anchor_p95_us={anchor_p95_us}\n\
             \x20 repo_map_us={repo_map_us}\n\
             \x20 repo_map_files={} repo_map_tokens={}",
            map.files_included, map.estimated_tokens
        );

        #[cfg(not(debug_assertions))]
        {
            assert!(
                search_p95_us < 5_000,
                "search_symbols p95 exceeded 5ms budget: {search_p95_us} us"
            );
            assert!(
                anchor_p95_us < 5_000,
                "search_anchored p95 exceeded 5ms budget: {anchor_p95_us} us"
            );
            assert!(
                repo_map_us < 10_000,
                "get_repo_map exceeded 10ms budget: {repo_map_us} us"
            );
        }
    }
}
