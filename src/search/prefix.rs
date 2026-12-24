//! Sorted in-RAM prefix and exact-name symbol index.
//!
//! TurboFox is hash-indexed and does not support range scans, so `PrefixIndex` keeps a compact,
//! sorted `Vec<PrefixEntry>` in memory for $O(\log N + k)$ Tier-1 (exact) and Tier-2 (prefix)
//! lookups. Each symbol contributes its lowercased `name` and, when distinct, its lowercased
//! `qualified_name`.

use std::collections::HashSet;

use crate::error::Result;
use crate::traits::StorageEngine;
use crate::types::{Symbol, SymbolId};

/// Single lowercased name-to-symbol mapping stored in sorted order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PrefixEntry {
    pub(crate) key: String,
    pub(crate) symbol_id: SymbolId,
}

/// Compact sorted index supporting fast exact and prefix lookups over symbol names.
pub(crate) struct PrefixIndex {
    entries: Vec<PrefixEntry>,
    total_symbols: usize,
}

impl PrefixIndex {
    /// Builds a `PrefixIndex` by scanning every indexed file and symbol in `store`.
    pub(crate) fn build_from_store<S: StorageEngine>(store: &S) -> Result<Self> {
        let files = store.list_files()?;
        let mut entries = Vec::new();
        let mut total_symbols = 0usize;

        for file in files {
            let symbols = store.get_file_symbols(file.id)?;
            total_symbols = total_symbols.saturating_add(symbols.len());
            for sym in symbols {
                push_symbol_entries(&mut entries, &sym);
            }
        }

        sort_and_dedup(&mut entries);
        Ok(Self {
            entries,
            total_symbols,
        })
    }

    /// Returns up to `max_results` deduplicated `SymbolId`s whose lowercased key equals
    /// `query_lower`.
    pub(crate) fn exact_matches(&self, query_lower: &str, max_results: usize) -> Vec<SymbolId> {
        if query_lower.is_empty() || max_results == 0 {
            return Vec::new();
        }

        let start = self
            .entries
            .partition_point(|e| e.key.as_str() < query_lower);
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for entry in &self.entries[start..] {
            if entry.key != query_lower {
                break;
            }
            if seen.insert(entry.symbol_id) {
                out.push(entry.symbol_id);
                if out.len() >= max_results {
                    break;
                }
            }
        }

        out
    }

    /// Returns up to `max_results` deduplicated `SymbolId`s whose lowercased key starts with
    /// `prefix_lower`, excluding exact matches.
    pub(crate) fn prefix_matches(&self, prefix_lower: &str, max_results: usize) -> Vec<SymbolId> {
        if prefix_lower.is_empty() || max_results == 0 {
            return Vec::new();
        }

        let start = self
            .entries
            .partition_point(|e| e.key.as_str() < prefix_lower);
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        for entry in &self.entries[start..] {
            if !entry.key.starts_with(prefix_lower) {
                break;
            }
            if entry.key == prefix_lower {
                continue;
            }
            if seen.insert(entry.symbol_id) {
                out.push(entry.symbol_id);
                if out.len() >= max_results {
                    break;
                }
            }
        }

        out
    }

    /// Replaces index entries for a re-indexed file by removing `old_symbol_ids` and inserting
    /// `new_symbols`.
    #[allow(dead_code)]
    pub(crate) fn upsert_file_symbols(
        &mut self,
        old_symbol_ids: &[SymbolId],
        new_symbols: &[Symbol],
    ) {
        if !old_symbol_ids.is_empty() {
            let stale: HashSet<SymbolId> = old_symbol_ids.iter().copied().collect();
            self.entries.retain(|e| !stale.contains(&e.symbol_id));
            self.total_symbols = self.total_symbols.saturating_sub(stale.len());
        }

        if !new_symbols.is_empty() {
            self.entries.reserve(new_symbols.len().saturating_mul(2));
            for sym in new_symbols {
                push_symbol_entries(&mut self.entries, sym);
            }
            self.total_symbols = self.total_symbols.saturating_add(new_symbols.len());
        }

        sort_and_dedup(&mut self.entries);
    }

    /// Returns the total number of indexed symbols tracked by this index.
    pub(crate) fn total_symbols(&self) -> usize {
        self.total_symbols
    }
}

fn push_symbol_entries(entries: &mut Vec<PrefixEntry>, sym: &Symbol) {
    let name_lower = sym.name.to_lowercase();
    if !name_lower.is_empty() {
        entries.push(PrefixEntry {
            key: name_lower.clone(),
            symbol_id: sym.id,
        });
    }
    let qual_lower = sym.qualified_name.to_lowercase();
    if !qual_lower.is_empty() && qual_lower != name_lower {
        entries.push(PrefixEntry {
            key: qual_lower,
            symbol_id: sym.id,
        });
    }
}

fn sort_and_dedup(entries: &mut Vec<PrefixEntry>) {
    entries.sort_unstable_by(|a, b| a.key.cmp(&b.key).then(a.symbol_id.cmp(&b.symbol_id)));
    entries.dedup_by(|a, b| a.key == b.key && a.symbol_id == b.symbol_id);
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::store::TurboStore;
    use crate::types::{FileId, FileIndexBatch, FileMeta, Language, SymbolKind};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_prefix_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_sym(id: u32, file_id: u32, name: &str, qualified: &str) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(file_id),
            name: name.to_string(),
            qualified_name: qualified.to_string(),
            kind: SymbolKind::Function,
            start_line: 0,
            end_line: 1,
            start_byte: 0,
            end_byte: 10,
            signature: format!("fn {name}()"),
            docstring: String::new(),
            is_test: false,
            is_public: true,
        }
    }

    #[test]
    fn exact_prefix_case_insensitive_and_qualified_names() {
        let dir = unique_temp_dir("basic");
        let mut store = TurboStore::open(&dir).unwrap();
        let syms = vec![
            make_sym(1, 0, "parse", "codec::parse"),
            make_sym(2, 0, "parse_header", "codec::parse_header"),
            make_sym(3, 0, "Parser", "ast::Parser"),
        ];
        store
            .upsert_file_index(FileIndexBatch {
                file: FileMeta {
                    id: FileId(0),
                    path: "src/lib.rs".to_string(),
                    language: Language::Rust,
                    content_hash: 1,
                    modified_unix_secs: 0,
                    size_bytes: 10,
                },
                symbols: syms,
                anchors: Vec::new(),
                symbol_postings: Vec::new(),
                trigram_postings: Vec::new(),
                anchor_postings: Vec::new(),
            })
            .unwrap();

        let idx = PrefixIndex::build_from_store(&store).unwrap();
        assert_eq!(idx.total_symbols(), 3);
        assert_eq!(idx.exact_matches("parse", 10), vec![SymbolId(1)]);
        assert_eq!(idx.exact_matches("codec::parse", 10), vec![SymbolId(1)]);
        assert_eq!(idx.exact_matches("parser", 10), vec![SymbolId(3)]);

        let pref = idx.prefix_matches("parse", 10);
        assert_eq!(pref, vec![SymbolId(2), SymbolId(3)]);

        assert!(idx.exact_matches("", 10).is_empty());
        assert!(idx.prefix_matches("", 10).is_empty());
        assert!(idx.exact_matches("nonexistent", 10).is_empty());
        assert!(idx.prefix_matches("zzz", 10).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_file_symbols_removes_stale_and_adds_new() {
        let mut idx = PrefixIndex {
            entries: Vec::new(),
            total_symbols: 0,
        };
        let old = vec![
            make_sym(1, 0, "alpha", "m::alpha"),
            make_sym(2, 0, "beta", "m::beta"),
        ];
        idx.upsert_file_symbols(&[], &old);
        assert_eq!(idx.total_symbols(), 2);
        assert_eq!(idx.exact_matches("alpha", 10), vec![SymbolId(1)]);

        let new = vec![make_sym(3, 0, "gamma", "m::gamma")];
        idx.upsert_file_symbols(&[SymbolId(1)], &new);
        assert_eq!(idx.total_symbols(), 2);
        assert!(idx.exact_matches("alpha", 10).is_empty());
        assert_eq!(idx.exact_matches("beta", 10), vec![SymbolId(2)]);
        assert_eq!(idx.exact_matches("gamma", 10), vec![SymbolId(3)]);
    }
}
