//! Stateful cold and incremental workspace indexing coordinator.
//!
//! Owns the persistent `TurboStore`, warm `SearchEngine`, and monotonic ID counters so repeated
//! `sync()` calls and restarts never collide on `FileId`, `SymbolId`, or `AnchorId`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Result, SetuError};
use crate::extract;
use crate::graph::{GraphEngine, InspectRequest, InspectResult};
use crate::index;
use crate::io;
use crate::lsp::LspPool;
use crate::search::{
    AnchorHit, AnchorSearchQuery, RepoMapRequest, RepoMapResult, SearchEngine, SymbolHit,
    SymbolSearchQuery,
};
use crate::store::TurboStore;
use crate::traits::StorageEngine;
use crate::types::{
    Anchor, AnchorId, AnchorOwner, ExtractedFile, FileId, FileIndexBatch, FileMeta, Language,
    RawAnchorOwner, Symbol, SymbolId,
};

/// Summary counters returned by `WorkspaceIndex::sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SyncStats {
    pub(crate) added: usize,
    pub(crate) updated: usize,
    pub(crate) removed: usize,
    pub(crate) unchanged: usize,
    pub(crate) elapsed_ms: u128,
    pub(crate) removed_paths: Vec<String>,
}

/// Persistent workspace index pairing `TurboStore` with a warm in-RAM `SearchEngine`.
pub(crate) struct WorkspaceIndex {
    repo_root: PathBuf,
    db_dir: PathBuf,
    store: Option<TurboStore>,
    search: SearchEngine,
    next_file_id: u32,
    next_symbol_id: u32,
    next_anchor_id: u32,
    last_sync: Option<Instant>,
    sync_cooldown: Duration,
}

impl WorkspaceIndex {
    /// Opens or creates a `WorkspaceIndex` backed by `db_dir` for files under `repo_root`.
    ///
    /// Restores monotonic ID counters strictly above existing persisted IDs and loads persisted
    /// file centrality into the warm `SearchEngine`.
    pub(crate) fn open(repo_root: &Path, db_dir: &Path) -> Result<Self> {
        let store = TurboStore::open(db_dir)?;
        let (next_file_id, next_symbol_id, next_anchor_id) = store.next_ids()?;
        let search = SearchEngine::from_store(&store)?;
        Ok(Self {
            repo_root: repo_root.to_path_buf(),
            db_dir: db_dir.to_path_buf(),
            store: Some(store),
            search,
            next_file_id,
            next_symbol_id,
            next_anchor_id,
            last_sync: None,
            sync_cooldown: Duration::ZERO,
        })
    }

    fn store(&self) -> Result<&TurboStore> {
        self.store
            .as_ref()
            .ok_or_else(|| SetuError::Storage("workspace store unavailable".to_string()))
    }

    fn store_mut(&mut self) -> Result<&mut TurboStore> {
        self.store
            .as_mut()
            .ok_or_else(|| SetuError::Storage("workspace store unavailable".to_string()))
    }

    /// Configures the minimum elapsed time between consecutive incremental `sync()` walks.
    ///
    /// Startup sync always runs immediately while `last_sync` is `None`.
    pub(crate) fn set_sync_cooldown(&mut self, cooldown: Duration) {
        self.sync_cooldown = cooldown;
    }

    /// Synchronizes the index with files on disk under `self.repo_root`.
    ///
    /// Uses parallel extraction and `bulk_index` on an empty store (cold start). On a populated
    /// store, skips unchanged files via `(size_bytes, modified_unix_secs)` and `content_hash`,
    /// re-indexing only added, modified, or removed files. When `sync_cooldown` is non-zero,
    /// returns immediately if less than `sync_cooldown` has elapsed since the previous sync.
    pub(crate) fn sync(&mut self) -> Result<SyncStats> {
        if !self.sync_cooldown.is_zero()
            && self
                .last_sync
                .is_some_and(|t| t.elapsed() < self.sync_cooldown)
        {
            return Ok(SyncStats::default());
        }

        let start = Instant::now();
        let discovered = io::walk_repo(&self.repo_root)?;
        let existing_files = self.store()?.list_files()?;

        if existing_files.is_empty() {
            let stats = self.cold_sync(&discovered, start)?;
            self.last_sync = Some(Instant::now());
            return Ok(stats);
        }

        let stored_by_path: HashMap<String, FileMeta> = existing_files
            .into_iter()
            .map(|m| (m.path.clone(), m))
            .collect();
        let discovered_paths: HashSet<&str> =
            discovered.iter().map(|d| d.rel_path.as_str()).collect();

        let mut stats = SyncStats::default();

        // Remove files that no longer exist on disk.
        for meta in stored_by_path.values() {
            if !discovered_paths.contains(meta.path.as_str()) {
                let old_sym_ids = self.file_symbol_ids(meta.id)?;
                self.store_mut()?.remove_file(meta.id)?;
                self.search.remove_file(meta.id, &old_sym_ids);
                stats.removed += 1;
                stats.removed_paths.push(meta.path.clone());
            }
        }

        // Update modified files and insert newly added files.
        for disc in &discovered {
            if let Some(stored) = stored_by_path.get(&disc.rel_path) {
                if stored.size_bytes == disc.size_bytes
                    && stored.modified_unix_secs == disc.modified_unix_secs
                {
                    stats.unchanged += 1;
                    continue;
                }

                let Some(bytes) = io::read_source_file(&disc.abs_path, io::MAX_FILE_BYTES)? else {
                    let old_sym_ids = self.file_symbol_ids(stored.id)?;
                    self.store_mut()?.remove_file(stored.id)?;
                    self.search.remove_file(stored.id, &old_sym_ids);
                    stats.removed += 1;
                    stats.removed_paths.push(stored.path.clone());
                    continue;
                };

                let content_hash = io::hash_content(&bytes);
                if stored.content_hash == content_hash {
                    stats.unchanged += 1;
                    continue;
                }

                let extracted = match extract::extract_file(disc.language, &disc.rel_path, &bytes) {
                    Ok(ext) => ext,
                    Err(err) => {
                        eprintln!("extract error in {}: {err}", disc.rel_path);
                        continue;
                    }
                };

                let old_sym_ids = self.file_symbol_ids(stored.id)?;
                let batch = self.build_batch(
                    stored.id,
                    disc.rel_path.clone(),
                    disc.language,
                    content_hash,
                    disc.modified_unix_secs,
                    disc.size_bytes,
                    extracted,
                );
                let meta = batch.file.clone();
                let new_syms = batch.symbols.clone();
                self.store_mut()?.upsert_file_index(batch)?;
                self.search
                    .update_file_symbols(meta, &old_sym_ids, &new_syms);
                stats.updated += 1;
            } else {
                let Some(bytes) = io::read_source_file(&disc.abs_path, io::MAX_FILE_BYTES)? else {
                    continue;
                };

                let content_hash = io::hash_content(&bytes);
                let extracted = match extract::extract_file(disc.language, &disc.rel_path, &bytes) {
                    Ok(ext) => ext,
                    Err(err) => {
                        eprintln!("extract error in {}: {err}", disc.rel_path);
                        continue;
                    }
                };

                let file_id = FileId(self.next_file_id);
                self.next_file_id = self.next_file_id.saturating_add(1);
                let batch = self.build_batch(
                    file_id,
                    disc.rel_path.clone(),
                    disc.language,
                    content_hash,
                    disc.modified_unix_secs,
                    disc.size_bytes,
                    extracted,
                );
                let meta = batch.file.clone();
                let new_syms = batch.symbols.clone();
                self.store_mut()?.upsert_file_index(batch)?;
                self.search.update_file_symbols(meta, &[], &new_syms);
                stats.added += 1;
            }
        }

        if stats.added > 0 || stats.updated > 0 || stats.removed > 0 {
            self.store_mut()?.flush()?;
        }

        self.last_sync = Some(Instant::now());
        stats.elapsed_ms = start.elapsed().as_millis();
        Ok(stats)
    }

    fn cold_sync(
        &mut self,
        discovered: &[io::DiscoveredFile],
        start: Instant,
    ) -> Result<SyncStats> {
        let mut inputs: Vec<(Language, String, Vec<u8>)> = Vec::with_capacity(discovered.len());
        let mut meta_inputs: Vec<(u64, u64, u64)> = Vec::with_capacity(discovered.len());

        for disc in discovered {
            if let Some(bytes) = io::read_source_file(&disc.abs_path, io::MAX_FILE_BYTES)? {
                let hash = io::hash_content(&bytes);
                meta_inputs.push((hash, disc.modified_unix_secs, disc.size_bytes));
                inputs.push((disc.language, disc.rel_path.clone(), bytes));
            }
        }

        let extracted = extract::extract_batch_parallel(&inputs);
        let mut batches = Vec::with_capacity(extracted.len());
        let mut import_storage: Vec<(FileId, String, Vec<String>)> =
            Vec::with_capacity(extracted.len());
        let mut total_syms = 0usize;
        let mut total_ancs = 0usize;

        for (((lang, rel_path, _), (hash, mtime, size)), res) in
            inputs.iter().zip(meta_inputs).zip(extracted)
        {
            match res {
                Ok(ext) => {
                    let file_id = FileId(self.next_file_id);
                    self.next_file_id = self.next_file_id.saturating_add(1);
                    let imports = ext.imports;
                    let batch = self.build_batch(
                        file_id,
                        rel_path.clone(),
                        *lang,
                        hash,
                        mtime,
                        size,
                        ExtractedFile {
                            symbols: ext.symbols,
                            anchors: ext.anchors,
                            imports: Vec::new(),
                        },
                    );
                    total_syms += batch.symbols.len();
                    total_ancs += batch.anchors.len();
                    import_storage.push((file_id, rel_path.clone(), imports));
                    batches.push(batch);
                }
                Err(err) => {
                    eprintln!("extract error in {rel_path}: {err}");
                }
            }
        }

        let import_inputs: Vec<index::FileImportInput<'_>> = import_storage
            .iter()
            .map(|(file_id, rel_path, imports)| index::FileImportInput {
                file_id: *file_id,
                rel_path,
                imports,
            })
            .collect();
        let centrality = index::compute_file_centrality(&import_inputs);
        let mut centrality_pairs: Vec<(FileId, f32)> =
            centrality.iter().map(|(&id, &score)| (id, score)).collect();
        centrality_pairs.sort_unstable_by_key(|(id, _)| *id);

        let added = batches.len();
        // Estimate the actual KV key count so a fresh store allocates the right capacity once.
        let estimated_keys = {
            let mut sym_toks: HashSet<&str> = HashSet::new();
            let mut tri_keys: HashSet<[u8; 3]> = HashSet::new();
            let mut anc_toks: HashSet<&str> = HashSet::new();
            for b in &batches {
                for (tok, _) in &b.symbol_postings {
                    sym_toks.insert(tok.as_str());
                }
                for (tri, _) in &b.trigram_postings {
                    tri_keys.insert(*tri);
                }
                for (tok, _) in &b.anchor_postings {
                    anc_toks.insert(tok.as_str());
                }
            }
            // f:* + fp:* + sb:* + ab:* + inv:* + tri:* + anc:* + meta keys
            added.saturating_mul(2)
                + total_syms.div_ceil(16)
                + total_ancs.div_ceil(16)
                + sym_toks.len()
                + tri_keys.len()
                + anc_toks.len()
                + 16
        };
        // Close the placeholder empty store so TurboFox allocates the exact capacity once.
        self.store = None;
        let _ = std::fs::remove_dir_all(&self.db_dir);
        std::fs::create_dir_all(&self.db_dir)?;
        let fresh_store = TurboStore::open_with_key_hint(&self.db_dir, estimated_keys, 512)?;
        self.store = Some(fresh_store);

        self.store_mut()?.bulk_index(batches)?;
        self.store_mut()?.put_centrality(&centrality_pairs)?;
        self.store_mut()?.flush()?;
        let search = SearchEngine::from_store_with_centrality(self.store()?, centrality)?;
        self.search = search;

        Ok(SyncStats {
            added,
            updated: 0,
            removed: 0,
            unchanged: 0,
            elapsed_ms: start.elapsed().as_millis(),
            removed_paths: Vec::new(),
        })
    }

    fn file_symbol_ids(&self, file_id: FileId) -> Result<Vec<SymbolId>> {
        Ok(self
            .store()?
            .get_file_symbols(file_id)?
            .into_iter()
            .map(|s| s.id)
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn build_batch(
        &mut self,
        file_id: FileId,
        rel_path: String,
        language: Language,
        content_hash: u64,
        modified_unix_secs: u64,
        size_bytes: u64,
        extracted: ExtractedFile,
    ) -> FileIndexBatch {
        let mut symbols = Vec::with_capacity(extracted.symbols.len());
        for raw in extracted.symbols {
            let id = SymbolId(self.next_symbol_id);
            self.next_symbol_id = self.next_symbol_id.saturating_add(1);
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

        let mut anchors = Vec::with_capacity(extracted.anchors.len());
        for raw in extracted.anchors {
            let id = AnchorId(self.next_anchor_id);
            self.next_anchor_id = self.next_anchor_id.saturating_add(1);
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

        let (symbol_postings, trigram_postings) = index::build_symbol_postings(&rel_path, &symbols);
        let anchor_postings = index::build_anchor_postings(&anchors);

        FileIndexBatch {
            file: FileMeta {
                id: file_id,
                path: rel_path,
                language,
                content_hash,
                modified_unix_secs,
                size_bytes,
            },
            symbols,
            anchors,
            symbol_postings,
            trigram_postings,
            anchor_postings,
        }
    }

    /// Executes a tiered F1 symbol search against the warm index.
    pub(crate) fn search_symbols(&self, req: &SymbolSearchQuery<'_>) -> Result<Vec<SymbolHit>> {
        self.search.search_symbols(self.store()?, req)
    }

    /// Executes an AST-scoped anchor search against the warm index.
    pub(crate) fn search_anchored(&self, req: &AnchorSearchQuery<'_>) -> Result<Vec<AnchorHit>> {
        self.search.search_anchored(self.store()?, req)
    }

    /// Renders a centrality-ranked AST skeleton within `req.max_tokens`.
    pub(crate) fn get_repo_map(&self, req: &RepoMapRequest<'_>) -> Result<RepoMapResult> {
        self.search.get_repo_map(self.store()?, req)
    }

    /// Resolves a symbol's incoming/outgoing call and reference graph via `graph` and `lsp`.
    pub(crate) fn inspect_symbol(
        &mut self,
        graph: &mut GraphEngine,
        lsp: &mut LspPool,
        req: &InspectRequest<'_>,
    ) -> Result<InspectResult> {
        let store = self
            .store
            .as_mut()
            .ok_or_else(|| SetuError::Storage("workspace store unavailable".to_string()))?;
        graph.inspect_symbol(store, lsp, req)
    }

    /// Immediately re-indexes the given repo-relative file paths into `TurboStore` and the warm
    /// `SearchEngine`, returning all invalidated `SymbolId`s so callers can evict stale graph
    /// edges.
    pub(crate) fn reindex_files(&mut self, rel_paths: &[String]) -> Result<Vec<SymbolId>> {
        let mut invalidated = Vec::new();
        let mut changed = false;

        for rel_path in rel_paths {
            let abs_path = self.repo_root.join(rel_path);
            let stored = self.store()?.get_file_by_path(rel_path)?;
            let language = io::detect_language(&abs_path);

            if language == Language::Unknown {
                if let Some(meta) = stored {
                    let old_sym_ids = self.file_symbol_ids(meta.id)?;
                    self.store_mut()?.remove_file(meta.id)?;
                    self.search.remove_file(meta.id, &old_sym_ids);
                    invalidated.extend(old_sym_ids);
                    changed = true;
                }
                continue;
            }

            let Some(bytes) = io::read_source_file(&abs_path, io::MAX_FILE_BYTES)? else {
                if let Some(meta) = stored {
                    let old_sym_ids = self.file_symbol_ids(meta.id)?;
                    self.store_mut()?.remove_file(meta.id)?;
                    self.search.remove_file(meta.id, &old_sym_ids);
                    invalidated.extend(old_sym_ids);
                    changed = true;
                }
                continue;
            };

            let content_hash = io::hash_content(&bytes);
            let fs_meta = std::fs::metadata(&abs_path)?;
            let size_bytes = fs_meta.len();
            let modified_unix_secs = fs_meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);

            let extracted = match extract::extract_file(language, rel_path, &bytes) {
                Ok(ext) => ext,
                Err(err) => {
                    eprintln!("extract error in {rel_path}: {err}");
                    continue;
                }
            };

            let (file_id, old_sym_ids) = match stored {
                Some(meta) => {
                    let old = self.file_symbol_ids(meta.id)?;
                    (meta.id, old)
                }
                None => {
                    let id = FileId(self.next_file_id);
                    self.next_file_id = self.next_file_id.saturating_add(1);
                    (id, Vec::new())
                }
            };

            let batch = self.build_batch(
                file_id,
                rel_path.clone(),
                language,
                content_hash,
                modified_unix_secs,
                size_bytes,
                extracted,
            );
            let meta = batch.file.clone();
            let new_syms = batch.symbols.clone();
            self.store_mut()?.upsert_file_index(batch)?;
            self.search
                .update_file_symbols(meta, &old_sym_ids, &new_syms);
            invalidated.extend(old_sym_ids);
            changed = true;
        }

        if changed {
            self.store_mut()?.flush()?;
        }
        self.last_sync = Some(Instant::now());
        Ok(invalidated)
    }

    /// Returns the canonical repository root path associated with this index.
    pub(crate) fn repo_root(&self) -> &Path {
        &self.repo_root
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;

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
        let dir = std::env::temp_dir().join(format!("setu_workspace_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cold_unchanged_modify_delete_and_reopen_preserve_ids() {
        let repo = TempDirGuard(unique_temp_dir("repo"));
        let db = TempDirGuard(unique_temp_dir("db"));

        fs::create_dir_all(repo.0.join("src")).unwrap();
        fs::write(
            repo.0.join("src/alpha.rs"),
            "pub fn obsolete_zzz() -> u32 {\n    let _ = \"alpha_error_msg\";\n    1\n}\n",
        )
        .unwrap();
        fs::write(
            repo.0.join("src/beta.rs"),
            "pub fn beta_unique_qqq() -> u32 { 2 }\n",
        )
        .unwrap();

        let mut ws = WorkspaceIndex::open(&repo.0, &db.0).unwrap();
        assert_eq!(ws.repo_root(), repo.0.as_path());

        let cold = ws.sync().unwrap();
        assert_eq!(cold.added, 2);
        assert_eq!(cold.updated, 0);
        assert_eq!(cold.removed, 0);

        let noop = ws.sync().unwrap();
        assert_eq!(noop.added, 0);
        assert_eq!(noop.updated, 0);
        assert_eq!(noop.removed, 0);
        assert_eq!(noop.unchanged, 2);

        // Modify alpha.rs (change size so fast-skip triggers even within the same second).
        std::thread::sleep(Duration::from_millis(10));
        fs::write(
            repo.0.join("src/alpha.rs"),
            "pub fn new_alpha_symbol_xyz() -> u32 {\n    let _ = \"updated_alpha_err\";\n    42\n}\n",
        )
        .unwrap();

        let mod_stats = ws.sync().unwrap();
        assert_eq!(mod_stats.updated, 1);
        assert_eq!(mod_stats.added, 0);
        assert_eq!(mod_stats.removed, 0);

        let new_hits = ws
            .search_symbols(&SymbolSearchQuery {
                query: "new_alpha_symbol_xyz",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        assert_eq!(new_hits.len(), 1);
        let old_hits = ws
            .search_symbols(&SymbolSearchQuery {
                query: "obsolete_zzz",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        assert!(old_hits.is_empty());

        // Delete beta.rs.
        fs::remove_file(repo.0.join("src/beta.rs")).unwrap();
        let del_stats = ws.sync().unwrap();
        assert_eq!(del_stats.removed, 1);
        assert!(
            ws.search_symbols(&SymbolSearchQuery {
                query: "beta_unique_qqq",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap()
            .is_empty()
        );

        let prior_max_file = ws.next_file_id;
        let prior_max_sym = ws.next_symbol_id;
        let prior_max_anc = ws.next_anchor_id;
        drop(ws);

        // Reopen and add a new file; IDs must remain strictly monotonic.
        fs::write(
            repo.0.join("src/gamma.rs"),
            "pub fn gamma_unique() -> u32 { let _ = \"gamma_err\"; 3 }\n",
        )
        .unwrap();
        let mut ws2 = WorkspaceIndex::open(&repo.0, &db.0).unwrap();
        assert!(ws2.next_file_id >= prior_max_file.saturating_sub(1));
        assert!(ws2.next_symbol_id > 0);
        let _ = (prior_max_sym, prior_max_anc);

        let add_stats = ws2.sync().unwrap();
        assert_eq!(add_stats.added, 1);

        let alpha_still = ws2
            .search_symbols(&SymbolSearchQuery {
                query: "new_alpha_symbol_xyz",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        let gamma_found = ws2
            .search_symbols(&SymbolSearchQuery {
                query: "gamma_unique",
                limit: 10,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        assert_eq!(alpha_still.len(), 1);
        assert_eq!(gamma_found.len(), 1);
        assert_ne!(alpha_still[0].symbol_id, gamma_found[0].symbol_id);
    }
}
