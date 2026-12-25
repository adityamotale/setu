//! Persistent `StorageEngine` backed by `turbofox::TurboFox`.
//!
//! Each repository strictly owns one isolated `TurboStore` directory (never shared across repos).
//! Enforces TurboFox's key (`1..=255` B) and value (`<= 65_535` B) bounds by hashing long tokens
//! into `h:<16-hex>` keys and transparently chunking values above `CHUNK_SIZE` bytes.
//! Uses `SyncMode::Manual` so bulk writes remain in memory until `flush()` is called.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use turbofox::{CapacityHint, TurboCfg, TurboFox};

use crate::error::{Result, SetuError};
use crate::io::hash_content;
use crate::store::codec;
use crate::traits::StorageEngine;
use crate::types::{
    Anchor, AnchorId, AnchorPosting, FileId, FileIndexBatch, FileMeta, GraphEdge, Posting, Symbol,
    SymbolId,
};

const MAX_RAW_TOKEN_KEY_LEN: usize = 200;
const CHUNK_SIZE: usize = 60_000;
const CHUNK_TAG_INLINE: u8 = 0;
const CHUNK_TAG_SPLIT: u8 = 1;
const META_FILES_KEY: &[u8] = b"meta:files";
const META_CENTRALITY_KEY: &[u8] = b"meta:centrality";
const ID_BUCKET_SHIFT: u32 = 4;

fn map_turbo_err(err: impl std::fmt::Display) -> SetuError {
    SetuError::Storage(err.to_string())
}

fn id_key(prefix: &[u8], id: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(prefix.len() + 4);
    k.extend_from_slice(prefix);
    k.extend_from_slice(&id.to_be_bytes());
    k
}

fn path_bucket_key(path: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(3 + 8);
    k.extend_from_slice(b"fp:");
    k.extend_from_slice(&hash_content(path.as_bytes()).to_be_bytes());
    k
}

fn token_key(prefix: &[u8], token: &str) -> Vec<u8> {
    let mut k = Vec::with_capacity(prefix.len() + token.len().min(18));
    k.extend_from_slice(prefix);
    if token.len() <= MAX_RAW_TOKEN_KEY_LEN {
        k.extend_from_slice(token.as_bytes());
    } else {
        let hash = hash_content(token.as_bytes());
        k.extend_from_slice(format!("h:{hash:016x}").as_bytes());
    }
    k
}

fn trigram_key(tri: [u8; 3]) -> [u8; 7] {
    [b't', b'r', b'i', b':', tri[0], tri[1], tri[2]]
}

fn chunk_key(base_key: &[u8], idx: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(base_key.len() + 5);
    k.extend_from_slice(base_key);
    k.push(b':');
    k.extend_from_slice(&idx.to_be_bytes());
    k
}

/// Persistent TurboFox-backed index store with surgical single-file invalidation.
pub(crate) struct TurboStore {
    db: TurboFox,
}

impl TurboStore {
    /// Opens or creates a TurboFox database in `dir` with a lean default capacity hint suited for
    /// existing or small repositories (`64` estimated files).
    #[allow(dead_code)]
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        Self::open_with_estimate(dir, 64)
    }

    /// Opens or creates a TurboFox database in `dir` with a proportional, memory-bounded
    /// `CapacityHint` sized from `estimated_files` so small repos stay lean and large repos avoid
    /// repeated `mmap` resizes.
    pub(crate) fn open_with_estimate(dir: &Path, estimated_files: usize) -> Result<Self> {
        let estimated_keys = estimated_files.saturating_mul(8).clamp(512, 262_144);
        Self::open_with_key_hint(dir, estimated_keys, 1024)
    }

    /// Opens or creates a TurboFox database in `dir` sized from an explicit key count and average
    /// value size.
    pub(crate) fn open_with_key_hint(
        dir: &Path,
        estimated_keys: usize,
        avg_val_bytes: usize,
    ) -> Result<Self> {
        let keys = estimated_keys.clamp(512, 262_144);
        let val_len = avg_val_bytes.clamp(64, 4_096);
        let hint = CapacityHint::new().with_kv(keys, 16, val_len);
        let cfg = TurboCfg::manual(dir)
            .with_lookup_cache(true)
            .with_capacity_hint(hint);
        let db = TurboFox::open_or_create(cfg).map_err(map_turbo_err)?;
        Ok(Self { db })
    }

    fn set_raw(&self, key: &[u8], val: &[u8]) -> Result<()> {
        self.db.set(key, val).map_err(map_turbo_err)?;
        Ok(())
    }

    fn get_raw(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.db.get(key).map_err(map_turbo_err)
    }

    fn del_raw(&self, key: &[u8]) -> Result<()> {
        self.db.del(key).map_err(map_turbo_err)?;
        Ok(())
    }

    fn existing_chunk_count(&self, base_key: &[u8]) -> Result<u32> {
        let Some(header) = self.get_raw(base_key)? else {
            return Ok(0);
        };
        if header.len() == 5 && header[0] == CHUNK_TAG_SPLIT {
            let arr: [u8; 4] = header[1..5]
                .try_into()
                .map_err(|_| SetuError::Storage("invalid chunk header length".to_string()))?;
            Ok(u32::from_le_bytes(arr))
        } else {
            Ok(0)
        }
    }

    fn put_chunked_fresh(&self, base_key: &[u8], payload: &[u8]) -> Result<()> {
        if payload.len() <= CHUNK_SIZE {
            let mut buf = Vec::with_capacity(1 + payload.len());
            buf.push(CHUNK_TAG_INLINE);
            buf.extend_from_slice(payload);
            return self.set_raw(base_key, &buf);
        }

        let chunks: Vec<&[u8]> = payload.chunks(CHUNK_SIZE).collect();
        let new_count = u32::try_from(chunks.len())
            .map_err(|_| SetuError::Storage("chunk count exceeds u32::MAX".to_string()))?;
        for (i, slice) in chunks.iter().enumerate() {
            let idx = u32::try_from(i)
                .map_err(|_| SetuError::Storage("chunk index exceeds u32::MAX".to_string()))?;
            self.set_raw(&chunk_key(base_key, idx), slice)?;
        }
        let mut header = [0u8; 5];
        header[0] = CHUNK_TAG_SPLIT;
        header[1..5].copy_from_slice(&new_count.to_le_bytes());
        self.set_raw(base_key, &header)
    }

    fn put_chunked(&self, base_key: &[u8], payload: &[u8]) -> Result<()> {
        let old_chunks = self.existing_chunk_count(base_key)?;
        if payload.len() <= CHUNK_SIZE {
            let mut buf = Vec::with_capacity(1 + payload.len());
            buf.push(CHUNK_TAG_INLINE);
            buf.extend_from_slice(payload);
            self.set_raw(base_key, &buf)?;
            for idx in 0..old_chunks {
                self.del_raw(&chunk_key(base_key, idx))?;
            }
            return Ok(());
        }

        let chunks: Vec<&[u8]> = payload.chunks(CHUNK_SIZE).collect();
        let new_count = u32::try_from(chunks.len())
            .map_err(|_| SetuError::Storage("chunk count exceeds u32::MAX".to_string()))?;
        for (i, slice) in chunks.iter().enumerate() {
            let idx = u32::try_from(i)
                .map_err(|_| SetuError::Storage("chunk index exceeds u32::MAX".to_string()))?;
            self.set_raw(&chunk_key(base_key, idx), slice)?;
        }
        let mut header = [0u8; 5];
        header[0] = CHUNK_TAG_SPLIT;
        header[1..5].copy_from_slice(&new_count.to_le_bytes());
        self.set_raw(base_key, &header)?;

        for idx in new_count..old_chunks {
            self.del_raw(&chunk_key(base_key, idx))?;
        }
        Ok(())
    }

    fn get_chunked(&self, base_key: &[u8]) -> Result<Option<Vec<u8>>> {
        let Some(data) = self.get_raw(base_key)? else {
            return Ok(None);
        };
        let Some((&tag, rest)) = data.split_first() else {
            return Err(SetuError::Storage("empty chunked value header".to_string()));
        };
        match tag {
            CHUNK_TAG_INLINE => Ok(Some(rest.to_vec())),
            CHUNK_TAG_SPLIT => {
                if rest.len() != 4 {
                    return Err(SetuError::Storage("corrupt split chunk header".to_string()));
                }
                let arr: [u8; 4] = rest
                    .try_into()
                    .map_err(|_| SetuError::Storage("invalid chunk count bytes".to_string()))?;
                let count = u32::from_le_bytes(arr);
                let mut out = Vec::with_capacity(
                    usize::try_from(count)
                        .unwrap_or(0)
                        .saturating_mul(CHUNK_SIZE),
                );
                for idx in 0..count {
                    let part = self
                        .get_raw(&chunk_key(base_key, idx))?
                        .ok_or_else(|| SetuError::Storage(format!("missing chunk {idx}")))?;
                    out.extend_from_slice(&part);
                }
                Ok(Some(out))
            }
            other => Err(SetuError::Storage(format!("unknown chunk tag: {other}"))),
        }
    }

    fn del_chunked(&self, base_key: &[u8]) -> Result<()> {
        let old_chunks = self.existing_chunk_count(base_key)?;
        for idx in 0..old_chunks {
            self.del_raw(&chunk_key(base_key, idx))?;
        }
        self.del_raw(base_key)
    }

    fn load_meta_files(&self) -> Result<Vec<u32>> {
        match self.get_chunked(META_FILES_KEY)? {
            Some(bytes) => codec::decode_u32_vec(&bytes),
            None => Ok(Vec::new()),
        }
    }

    fn save_meta_files(&self, ids: &[u32]) -> Result<()> {
        if ids.is_empty() {
            self.del_chunked(META_FILES_KEY)
        } else {
            self.put_chunked(META_FILES_KEY, &codec::encode_u32_vec(ids)?)
        }
    }

    fn remove_edges_for_symbol(&self, sym_id: SymbolId) -> Result<()> {
        let out_key = id_key(b"out:", sym_id.0);
        let Some(raw) = self.get_chunked(&out_key)? else {
            return Ok(());
        };
        let edges = codec::decode_edges(&raw)?;
        self.del_chunked(&out_key)?;

        let mut targets: BTreeSet<u32> = BTreeSet::new();
        for e in edges {
            targets.insert(e.to.0);
        }
        for target in targets {
            let in_key = id_key(b"in:", target);
            if let Some(in_raw) = self.get_chunked(&in_key)? {
                let mut incoming = codec::decode_edges(&in_raw)?;
                let before = incoming.len();
                incoming.retain(|e| e.from != sym_id);
                if incoming.len() != before {
                    if incoming.is_empty() {
                        self.del_chunked(&in_key)?;
                    } else {
                        self.put_chunked(&in_key, &codec::encode_edges(&incoming)?)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn load_u32_list(&self, key: &[u8]) -> Result<Vec<u32>> {
        match self.get_chunked(key)? {
            Some(raw) => codec::decode_u32_vec(&raw),
            None => Ok(Vec::new()),
        }
    }

    /// Returns monotonic next `(file_id, symbol_id, anchor_id)` counters strictly greater than
    /// any ID currently persisted in the store.
    pub(crate) fn next_ids(&self) -> Result<(u32, u32, u32)> {
        let mut next_file = 0u32;
        let mut next_sym = 0u32;
        let mut next_anc = 0u32;
        for id in self.load_meta_files()? {
            next_file = next_file.max(id.saturating_add(1));
            if let Some(raw) = self.get_chunked(&id_key(b"f:", id))? {
                let rec = codec::decode_file_record(&raw)?;
                for sid in rec.sym_ids {
                    next_sym = next_sym.max(sid.saturating_add(1));
                }
                for aid in rec.anc_ids {
                    next_anc = next_anc.max(aid.saturating_add(1));
                }
            }
        }
        Ok((next_file, next_sym, next_anc))
    }
}

impl StorageEngine for TurboStore {
    fn upsert_file_index(&mut self, batch: FileIndexBatch) -> Result<()> {
        let fid = batch.file.id;
        let f_key = id_key(b"f:", fid.0);
        if self.get_raw(&f_key)?.is_some() {
            self.remove_file(fid)?;
        }
        if let Some(existing) = self.get_file_by_path(&batch.file.path)? {
            self.remove_file(existing.id)?;
        }

        // Persist collision-safe path bucket entry.
        let pb_key = path_bucket_key(&batch.file.path);
        let mut bucket = match self.get_chunked(&pb_key)? {
            Some(raw) => codec::decode_path_bucket(&raw)?,
            None => Vec::new(),
        };
        bucket.retain(|(p, _)| p != &batch.file.path);
        bucket.push((batch.file.path.clone(), fid));
        self.put_chunked(&pb_key, &codec::encode_path_bucket(&bucket)?)?;

        // Update sorted active file ID list.
        let mut file_ids = self.load_meta_files()?;
        if let Err(pos) = file_ids.binary_search(&fid.0) {
            file_ids.insert(pos, fid.0);
            self.save_meta_files(&file_ids)?;
        }

        // Store symbols grouped into fixed-ID buckets (`sb:<id >> 4>`).
        let mut sym_ids = Vec::with_capacity(batch.symbols.len());
        let mut sym_buckets: HashMap<u32, Vec<Symbol>> = HashMap::new();
        for sym in batch.symbols {
            sym_ids.push(sym.id.0);
            sym_buckets
                .entry(sym.id.0 >> ID_BUCKET_SHIFT)
                .or_default()
                .push(sym);
        }
        for (bucket_id, new_syms) in sym_buckets {
            let key = id_key(b"sb:", bucket_id);
            let mut bucket = match self.get_chunked(&key)? {
                Some(raw) => codec::decode_symbol_bucket(&raw)?,
                None => Vec::new(),
            };
            for sym in new_syms {
                if let Some(pos) = bucket.iter().position(|s| s.id == sym.id) {
                    bucket[pos] = sym;
                } else {
                    bucket.push(sym);
                }
            }
            bucket.sort_by_key(|s| s.id);
            self.put_chunked(&key, &codec::encode_symbol_bucket(&bucket)?)?;
        }
        sym_ids.sort_unstable();
        sym_ids.dedup();

        // Store anchors grouped into fixed-ID buckets (`ab:<id >> 4>`).
        let mut anc_ids = Vec::with_capacity(batch.anchors.len());
        let mut anc_buckets: HashMap<u32, Vec<Anchor>> = HashMap::new();
        for anc in batch.anchors {
            anc_ids.push(anc.id.0);
            anc_buckets
                .entry(anc.id.0 >> ID_BUCKET_SHIFT)
                .or_default()
                .push(anc);
        }
        for (bucket_id, new_ancs) in anc_buckets {
            let key = id_key(b"ab:", bucket_id);
            let mut bucket = match self.get_chunked(&key)? {
                Some(raw) => codec::decode_anchor_bucket(&raw)?,
                None => Vec::new(),
            };
            for anc in new_ancs {
                if let Some(pos) = bucket.iter().position(|a| a.id == anc.id) {
                    bucket[pos] = anc;
                } else {
                    bucket.push(anc);
                }
            }
            bucket.sort_by_key(|a| a.id);
            self.put_chunked(&key, &codec::encode_anchor_bucket(&bucket)?)?;
        }
        anc_ids.sort_unstable();
        anc_ids.dedup();

        // Merge symbol postings grouped by token.
        let mut sym_by_tok: BTreeMap<String, Vec<Posting>> = BTreeMap::new();
        for (tok, posting) in batch.symbol_postings {
            sym_by_tok.entry(tok).or_default().push(posting);
        }
        let touched_sym_tokens: Vec<String> = sym_by_tok.keys().cloned().collect();
        for (tok, mut new_postings) in sym_by_tok {
            let key = token_key(b"inv:", &tok);
            let mut merged = self.get_symbol_postings(&tok)?;
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.symbol_id, p.field_mask, p.term_freq));
            merged.dedup_by_key(|p| p.symbol_id);
            self.put_chunked(&key, &codec::encode_postings(&merged)?)?;
        }

        // Merge trigram postings grouped by trigram.
        let mut tri_by_key: BTreeMap<[u8; 3], Vec<u32>> = BTreeMap::new();
        for (tri, sym_id) in batch.trigram_postings {
            tri_by_key.entry(tri).or_default().push(sym_id.0);
        }
        let touched_trigrams: Vec<[u8; 3]> = tri_by_key.keys().copied().collect();
        for (tri, mut new_ids) in tri_by_key {
            let key = trigram_key(tri);
            let mut merged = self.load_u32_list(&key)?;
            merged.append(&mut new_ids);
            merged.sort_unstable();
            merged.dedup();
            self.put_chunked(&key, &codec::encode_u32_vec(&merged)?)?;
        }

        // Merge anchor postings grouped by token.
        let mut anc_by_tok: BTreeMap<String, Vec<AnchorPosting>> = BTreeMap::new();
        for (tok, posting) in batch.anchor_postings {
            anc_by_tok.entry(tok).or_default().push(posting);
        }
        let touched_anc_tokens: Vec<String> = anc_by_tok.keys().cloned().collect();
        for (tok, mut new_postings) in anc_by_tok {
            let key = token_key(b"anc:", &tok);
            let mut merged = self.get_anchor_postings(&tok)?;
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.anchor_id, p.term_freq));
            merged.dedup_by_key(|p| p.anchor_id);
            self.put_chunked(&key, &codec::encode_anchor_postings(&merged)?)?;
        }

        // Persist packed per-file metadata and forward invalidation lists under a single key.
        let record = codec::FileRecord {
            meta: batch.file,
            sym_ids,
            anc_ids,
            sym_tokens: touched_sym_tokens,
            trigrams: touched_trigrams,
            anc_tokens: touched_anc_tokens,
        };
        self.put_chunked(&f_key, &codec::encode_file_record(&record)?)?;

        Ok(())
    }

    fn bulk_index(&mut self, batches: Vec<FileIndexBatch>) -> Result<()> {
        if batches.is_empty() {
            return Ok(());
        }

        let existing_file_ids = self.load_meta_files()?;
        let is_fresh = existing_file_ids.is_empty();

        // Remove any existing entries colliding on FileId or path before aggregating.
        if !is_fresh {
            for batch in &batches {
                let fid = batch.file.id;
                if self.get_raw(&id_key(b"f:", fid.0))?.is_some() {
                    self.remove_file(fid)?;
                }
                if let Some(existing) = self.get_file_by_path(&batch.file.path)? {
                    self.remove_file(existing.id)?;
                }
            }
        }

        let mut new_file_ids: Vec<u32> = Vec::with_capacity(batches.len());
        let mut path_buckets: HashMap<Vec<u8>, Vec<(String, FileId)>> =
            HashMap::with_capacity(batches.len());
        let mut sym_buckets: HashMap<u32, Vec<Symbol>> = HashMap::new();
        let mut anc_buckets: HashMap<u32, Vec<Anchor>> = HashMap::new();
        let mut sym_by_tok: HashMap<String, Vec<Posting>> = HashMap::new();
        let mut tri_by_key: HashMap<[u8; 3], Vec<u32>> = HashMap::new();
        let mut anc_by_tok: HashMap<String, Vec<AnchorPosting>> = HashMap::new();

        for batch in batches {
            let fid = batch.file.id;
            new_file_ids.push(fid.0);

            let pb_key = path_bucket_key(&batch.file.path);
            path_buckets
                .entry(pb_key)
                .or_default()
                .push((batch.file.path.clone(), fid));

            let mut sym_ids = Vec::with_capacity(batch.symbols.len());
            for sym in batch.symbols {
                sym_ids.push(sym.id.0);
                sym_buckets
                    .entry(sym.id.0 >> ID_BUCKET_SHIFT)
                    .or_default()
                    .push(sym);
            }
            sym_ids.sort_unstable();
            sym_ids.dedup();

            let mut anc_ids = Vec::with_capacity(batch.anchors.len());
            for anc in batch.anchors {
                anc_ids.push(anc.id.0);
                anc_buckets
                    .entry(anc.id.0 >> ID_BUCKET_SHIFT)
                    .or_default()
                    .push(anc);
            }
            anc_ids.sort_unstable();
            anc_ids.dedup();

            let mut touched_sym_tokens: Vec<String> =
                Vec::with_capacity(batch.symbol_postings.len());
            for (tok, posting) in batch.symbol_postings {
                touched_sym_tokens.push(tok.clone());
                sym_by_tok.entry(tok).or_default().push(posting);
            }
            touched_sym_tokens.sort_unstable();
            touched_sym_tokens.dedup();

            let mut touched_trigrams: Vec<[u8; 3]> =
                Vec::with_capacity(batch.trigram_postings.len());
            for (tri, sym_id) in batch.trigram_postings {
                touched_trigrams.push(tri);
                tri_by_key.entry(tri).or_default().push(sym_id.0);
            }
            touched_trigrams.sort_unstable();
            touched_trigrams.dedup();

            let mut touched_anc_tokens: Vec<String> =
                Vec::with_capacity(batch.anchor_postings.len());
            for (tok, posting) in batch.anchor_postings {
                touched_anc_tokens.push(tok.clone());
                anc_by_tok.entry(tok).or_default().push(posting);
            }
            touched_anc_tokens.sort_unstable();
            touched_anc_tokens.dedup();

            let f_key = id_key(b"f:", fid.0);
            let record = codec::FileRecord {
                meta: batch.file,
                sym_ids,
                anc_ids,
                sym_tokens: touched_sym_tokens,
                trigrams: touched_trigrams,
                anc_tokens: touched_anc_tokens,
            };
            let encoded = codec::encode_file_record(&record)?;
            if is_fresh {
                self.put_chunked_fresh(&f_key, &encoded)?;
            } else {
                self.put_chunked(&f_key, &encoded)?;
            }
        }

        // Write each symbol and anchor bucket key exactly once.
        for (bucket_id, mut new_syms) in sym_buckets {
            let key = id_key(b"sb:", bucket_id);
            if is_fresh {
                new_syms.sort_by_key(|s| s.id);
                new_syms.dedup_by_key(|s| s.id);
                self.put_chunked_fresh(&key, &codec::encode_symbol_bucket(&new_syms)?)?;
            } else {
                let mut bucket = match self.get_chunked(&key)? {
                    Some(raw) => codec::decode_symbol_bucket(&raw)?,
                    None => Vec::new(),
                };
                for sym in new_syms {
                    if let Some(pos) = bucket.iter().position(|s| s.id == sym.id) {
                        bucket[pos] = sym;
                    } else {
                        bucket.push(sym);
                    }
                }
                bucket.sort_by_key(|s| s.id);
                self.put_chunked(&key, &codec::encode_symbol_bucket(&bucket)?)?;
            }
        }
        for (bucket_id, mut new_ancs) in anc_buckets {
            let key = id_key(b"ab:", bucket_id);
            if is_fresh {
                new_ancs.sort_by_key(|a| a.id);
                new_ancs.dedup_by_key(|a| a.id);
                self.put_chunked_fresh(&key, &codec::encode_anchor_bucket(&new_ancs)?)?;
            } else {
                let mut bucket = match self.get_chunked(&key)? {
                    Some(raw) => codec::decode_anchor_bucket(&raw)?,
                    None => Vec::new(),
                };
                for anc in new_ancs {
                    if let Some(pos) = bucket.iter().position(|a| a.id == anc.id) {
                        bucket[pos] = anc;
                    } else {
                        bucket.push(anc);
                    }
                }
                bucket.sort_by_key(|a| a.id);
                self.put_chunked(&key, &codec::encode_anchor_bucket(&bucket)?)?;
            }
        }

        // Write each path bucket key exactly once.
        for (pb_key, entries) in path_buckets {
            if is_fresh {
                self.put_chunked_fresh(&pb_key, &codec::encode_path_bucket(&entries)?)?;
            } else {
                let mut bucket = match self.get_chunked(&pb_key)? {
                    Some(raw) => codec::decode_path_bucket(&raw)?,
                    None => Vec::new(),
                };
                for (path, fid) in entries {
                    bucket.retain(|(p, _)| p != &path);
                    bucket.push((path, fid));
                }
                self.put_chunked(&pb_key, &codec::encode_path_bucket(&bucket)?)?;
            }
        }

        // Update sorted active file ID list once.
        let mut file_ids = existing_file_ids;
        file_ids.extend(new_file_ids);
        file_ids.sort_unstable();
        file_ids.dedup();
        self.save_meta_files(&file_ids)?;

        // Write each unique inv:* key exactly once.
        for (tok, mut new_postings) in sym_by_tok {
            let key = token_key(b"inv:", &tok);
            let mut merged = if is_fresh {
                Vec::new()
            } else {
                self.get_symbol_postings(&tok)?
            };
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.symbol_id, p.field_mask, p.term_freq));
            merged.dedup_by_key(|p| p.symbol_id);
            let encoded = codec::encode_postings(&merged)?;
            if is_fresh {
                self.put_chunked_fresh(&key, &encoded)?;
            } else {
                self.put_chunked(&key, &encoded)?;
            }
        }

        // Write each unique tri:* key exactly once.
        for (tri, mut new_ids) in tri_by_key {
            let key = trigram_key(tri);
            let mut merged = if is_fresh {
                Vec::new()
            } else {
                self.load_u32_list(&key)?
            };
            merged.append(&mut new_ids);
            merged.sort_unstable();
            merged.dedup();
            let encoded = codec::encode_u32_vec(&merged)?;
            if is_fresh {
                self.put_chunked_fresh(&key, &encoded)?;
            } else {
                self.put_chunked(&key, &encoded)?;
            }
        }

        // Write each unique anc:* key exactly once.
        for (tok, mut new_postings) in anc_by_tok {
            let key = token_key(b"anc:", &tok);
            let mut merged = if is_fresh {
                Vec::new()
            } else {
                self.get_anchor_postings(&tok)?
            };
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.anchor_id, p.term_freq));
            merged.dedup_by_key(|p| p.anchor_id);
            let encoded = codec::encode_anchor_postings(&merged)?;
            if is_fresh {
                self.put_chunked_fresh(&key, &encoded)?;
            } else {
                self.put_chunked(&key, &encoded)?;
            }
        }
        Ok(())
    }

    fn remove_file(&mut self, file_id: FileId) -> Result<()> {
        let f_key = id_key(b"f:", file_id.0);
        let Some(rec_raw) = self.get_chunked(&f_key)? else {
            return Ok(());
        };
        let record = codec::decode_file_record(&rec_raw)?;

        let sym_set: HashSet<u32> = record.sym_ids.iter().copied().collect();
        let anc_set: HashSet<u32> = record.anc_ids.iter().copied().collect();

        let mut sym_buckets_to_prune: HashMap<u32, HashSet<u32>> = HashMap::new();
        for sid in &record.sym_ids {
            self.remove_edges_for_symbol(SymbolId(*sid))?;
            sym_buckets_to_prune
                .entry(*sid >> ID_BUCKET_SHIFT)
                .or_default()
                .insert(*sid);
        }
        for (bucket_id, ids) in sym_buckets_to_prune {
            let key = id_key(b"sb:", bucket_id);
            if let Some(raw) = self.get_chunked(&key)? {
                let mut bucket = codec::decode_symbol_bucket(&raw)?;
                bucket.retain(|s| !ids.contains(&s.id.0));
                if bucket.is_empty() {
                    self.del_chunked(&key)?;
                } else {
                    self.put_chunked(&key, &codec::encode_symbol_bucket(&bucket)?)?;
                }
            }
        }

        let mut anc_buckets_to_prune: HashMap<u32, HashSet<u32>> = HashMap::new();
        for aid in &record.anc_ids {
            anc_buckets_to_prune
                .entry(*aid >> ID_BUCKET_SHIFT)
                .or_default()
                .insert(*aid);
        }
        for (bucket_id, ids) in anc_buckets_to_prune {
            let key = id_key(b"ab:", bucket_id);
            if let Some(raw) = self.get_chunked(&key)? {
                let mut bucket = codec::decode_anchor_bucket(&raw)?;
                bucket.retain(|a| !ids.contains(&a.id.0));
                if bucket.is_empty() {
                    self.del_chunked(&key)?;
                } else {
                    self.put_chunked(&key, &codec::encode_anchor_bucket(&bucket)?)?;
                }
            }
        }

        for tok in record.sym_tokens {
            let key = token_key(b"inv:", &tok);
            let mut postings = self.get_symbol_postings(&tok)?;
            postings.retain(|p| !sym_set.contains(&p.symbol_id.0));
            if postings.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_postings(&postings)?)?;
            }
        }

        for tri in record.trigrams {
            let key = trigram_key(tri);
            let mut ids = self.load_u32_list(&key)?;
            ids.retain(|id| !sym_set.contains(id));
            if ids.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_u32_vec(&ids)?)?;
            }
        }

        for tok in record.anc_tokens {
            let key = token_key(b"anc:", &tok);
            let mut postings = self.get_anchor_postings(&tok)?;
            postings.retain(|p| !anc_set.contains(&p.anchor_id.0));
            if postings.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_anchor_postings(&postings)?)?;
            }
        }

        let pb_key = path_bucket_key(&record.meta.path);
        if let Some(pb_raw) = self.get_chunked(&pb_key)? {
            let mut bucket = codec::decode_path_bucket(&pb_raw)?;
            bucket.retain(|(p, id)| !(p == &record.meta.path && *id == file_id));
            if bucket.is_empty() {
                self.del_chunked(&pb_key)?;
            } else {
                self.put_chunked(&pb_key, &codec::encode_path_bucket(&bucket)?)?;
            }
        }

        let mut file_ids = self.load_meta_files()?;
        file_ids.retain(|id| *id != file_id.0);
        self.save_meta_files(&file_ids)?;

        self.del_chunked(&f_key)?;
        Ok(())
    }

    fn list_files(&self) -> Result<Vec<FileMeta>> {
        let file_ids = self.load_meta_files()?;
        let mut out = Vec::with_capacity(file_ids.len());
        for id in file_ids {
            if let Some(raw) = self.get_chunked(&id_key(b"f:", id))? {
                out.push(codec::decode_file_meta_prefix(&raw)?);
            }
        }
        Ok(out)
    }

    fn get_file(&self, id: FileId) -> Result<Option<FileMeta>> {
        match self.get_chunked(&id_key(b"f:", id.0))? {
            Some(raw) => Ok(Some(codec::decode_file_meta_prefix(&raw)?)),
            None => Ok(None),
        }
    }

    fn get_file_by_path(&self, path: &str) -> Result<Option<FileMeta>> {
        let Some(pb_raw) = self.get_chunked(&path_bucket_key(path))? else {
            return Ok(None);
        };
        let bucket = codec::decode_path_bucket(&pb_raw)?;
        for (p, file_id) in bucket {
            if p == path {
                return match self.get_chunked(&id_key(b"f:", file_id.0))? {
                    Some(raw) => Ok(Some(codec::decode_file_meta_prefix(&raw)?)),
                    None => Ok(None),
                };
            }
        }
        Ok(None)
    }

    fn get_symbol(&self, id: SymbolId) -> Result<Option<Symbol>> {
        let Some(raw) = self.get_chunked(&id_key(b"sb:", id.0 >> ID_BUCKET_SHIFT))? else {
            return Ok(None);
        };
        let bucket = codec::decode_symbol_bucket(&raw)?;
        Ok(bucket.into_iter().find(|s| s.id == id))
    }

    fn get_file_symbols(&self, file_id: FileId) -> Result<Vec<Symbol>> {
        let Some(raw) = self.get_chunked(&id_key(b"f:", file_id.0))? else {
            return Ok(Vec::new());
        };
        let ids = codec::decode_file_sym_ids(&raw)?;
        let mut out = Vec::with_capacity(ids.len());
        for sid in ids {
            if let Some(sym) = self.get_symbol(SymbolId(sid))? {
                out.push(sym);
            }
        }
        Ok(out)
    }

    fn get_anchor(&self, id: AnchorId) -> Result<Option<Anchor>> {
        let Some(raw) = self.get_chunked(&id_key(b"ab:", id.0 >> ID_BUCKET_SHIFT))? else {
            return Ok(None);
        };
        let bucket = codec::decode_anchor_bucket(&raw)?;
        Ok(bucket.into_iter().find(|a| a.id == id))
    }

    fn get_symbol_postings(&self, token: &str) -> Result<Vec<Posting>> {
        match self.get_chunked(&token_key(b"inv:", token))? {
            Some(raw) => codec::decode_postings(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn get_trigram_postings(&self, trigram: [u8; 3]) -> Result<Vec<SymbolId>> {
        let ids = self.load_u32_list(&trigram_key(trigram))?;
        Ok(ids.into_iter().map(SymbolId).collect())
    }

    fn get_anchor_postings(&self, token: &str) -> Result<Vec<AnchorPosting>> {
        match self.get_chunked(&token_key(b"anc:", token))? {
            Some(raw) => codec::decode_anchor_postings(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn put_edges(&mut self, from: SymbolId, edges: &[GraphEdge]) -> Result<()> {
        let out_key = id_key(b"out:", from.0);
        let old_edges = match self.get_chunked(&out_key)? {
            Some(raw) => codec::decode_edges(&raw)?,
            None => Vec::new(),
        };

        let old_set: HashSet<GraphEdge> = old_edges.iter().copied().collect();
        let new_set: HashSet<GraphEdge> = edges.iter().copied().collect();

        // Remove stale reverse edges.
        let mut stale_targets: BTreeSet<u32> = BTreeSet::new();
        for e in old_set.difference(&new_set) {
            stale_targets.insert(e.to.0);
        }
        for target in stale_targets {
            let in_key = id_key(b"in:", target);
            if let Some(in_raw) = self.get_chunked(&in_key)? {
                let mut incoming = codec::decode_edges(&in_raw)?;
                incoming.retain(|e| new_set.contains(e) || e.from != from);
                if incoming.is_empty() {
                    self.del_chunked(&in_key)?;
                } else {
                    self.put_chunked(&in_key, &codec::encode_edges(&incoming)?)?;
                }
            }
        }

        // Add new reverse edges.
        let mut added_by_target: BTreeMap<u32, Vec<GraphEdge>> = BTreeMap::new();
        for e in new_set.difference(&old_set) {
            added_by_target.entry(e.to.0).or_default().push(*e);
        }
        for (target, mut to_add) in added_by_target {
            let in_key = id_key(b"in:", target);
            let mut incoming = match self.get_chunked(&in_key)? {
                Some(raw) => codec::decode_edges(&raw)?,
                None => Vec::new(),
            };
            for e in to_add.drain(..) {
                if !incoming.contains(&e) {
                    incoming.push(e);
                }
            }
            self.put_chunked(&in_key, &codec::encode_edges(&incoming)?)?;
        }

        if edges.is_empty() {
            self.del_chunked(&out_key)?;
        } else {
            self.put_chunked(&out_key, &codec::encode_edges(edges)?)?;
        }
        Ok(())
    }

    fn get_outgoing_edges(&self, id: SymbolId) -> Result<Vec<GraphEdge>> {
        match self.get_chunked(&id_key(b"out:", id.0))? {
            Some(raw) => codec::decode_edges(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn get_incoming_edges(&self, id: SymbolId) -> Result<Vec<GraphEdge>> {
        match self.get_chunked(&id_key(b"in:", id.0))? {
            Some(raw) => codec::decode_edges(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn put_centrality(&mut self, scores: &[(FileId, f32)]) -> Result<()> {
        if scores.is_empty() {
            self.del_chunked(META_CENTRALITY_KEY)
        } else {
            self.put_chunked(META_CENTRALITY_KEY, &codec::encode_centrality(scores))
        }
    }

    fn get_centrality(&self) -> Result<Vec<(FileId, f32)>> {
        match self.get_chunked(META_CENTRALITY_KEY)? {
            Some(raw) => codec::decode_centrality(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.db.sync().map_err(map_turbo_err)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::types::{AnchorOwner, AnchorScope, EdgeKind, Language, SymbolKind};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_turbo_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_batch(
        fid: u32,
        path: &str,
        sid: u32,
        sym_name: &str,
        aid: u32,
        token: &str,
        tri: [u8; 3],
    ) -> FileIndexBatch {
        FileIndexBatch {
            file: FileMeta {
                id: FileId(fid),
                path: path.to_string(),
                language: Language::Rust,
                content_hash: u64::from(fid) + 100,
                modified_unix_secs: 1_700_000_000,
                size_bytes: 256,
            },
            symbols: vec![Symbol {
                id: SymbolId(sid),
                file_id: FileId(fid),
                name: sym_name.to_string(),
                qualified_name: format!("m::{sym_name}"),
                kind: SymbolKind::Function,
                start_line: 0,
                end_line: 5,
                start_byte: 0,
                end_byte: 64,
                signature: format!("fn {sym_name}()"),
                docstring: String::new(),
                is_test: false,
                is_public: true,
            }],
            anchors: vec![Anchor {
                id: AnchorId(aid),
                file_id: FileId(fid),
                owner: AnchorOwner::Symbol(SymbolId(sid)),
                scope: AnchorScope::ErrorMsg,
                text: "boom".to_string(),
                line: 2,
            }],
            symbol_postings: vec![(
                token.to_string(),
                Posting {
                    symbol_id: SymbolId(sid),
                    field_mask: 1,
                    term_freq: 1,
                },
            )],
            trigram_postings: vec![(tri, SymbolId(sid))],
            anchor_postings: vec![(
                "boom".to_string(),
                AnchorPosting {
                    anchor_id: AnchorId(aid),
                    term_freq: 1,
                },
            )],
        }
    }

    #[test]
    fn lifecycle_persists_across_reopen() {
        let dir = unique_temp_dir("persist");
        {
            let mut store = TurboStore::open(&dir).unwrap();
            let batch = sample_batch(1, "src/a.rs", 10, "parse", 100, "parse", *b"par");
            store.upsert_file_index(batch).unwrap();
            store.flush().unwrap();
        }
        {
            let store = TurboStore::open(&dir).unwrap();
            let file = store.get_file_by_path("src/a.rs").unwrap().unwrap();
            assert_eq!(file.id, FileId(1));
            assert_eq!(store.list_files().unwrap().len(), 1);
            assert!(store.get_symbol(SymbolId(10)).unwrap().is_some());
            assert_eq!(store.get_file_symbols(FileId(1)).unwrap().len(), 1);
            assert!(store.get_anchor(AnchorId(100)).unwrap().is_some());
            assert_eq!(store.get_symbol_postings("parse").unwrap().len(), 1);
            assert_eq!(
                store.get_trigram_postings(*b"par").unwrap(),
                vec![SymbolId(10)]
            );
            assert_eq!(store.get_anchor_postings("boom").unwrap().len(), 1);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_file_invalidates_only_target_file() {
        let dir = unique_temp_dir("invalidate");
        let mut store = TurboStore::open(&dir).unwrap();
        store
            .upsert_file_index(sample_batch(
                1, "src/a.rs", 10, "parse_a", 100, "parse", *b"par",
            ))
            .unwrap();
        store
            .upsert_file_index(sample_batch(
                2, "src/b.rs", 20, "parse_b", 200, "parse", *b"par",
            ))
            .unwrap();

        store.remove_file(FileId(1)).unwrap();

        assert!(store.get_file_by_path("src/a.rs").unwrap().is_none());
        assert!(store.get_symbol(SymbolId(10)).unwrap().is_none());
        assert!(store.get_anchor(AnchorId(100)).unwrap().is_none());

        assert!(store.get_file_by_path("src/b.rs").unwrap().is_some());
        assert!(store.get_symbol(SymbolId(20)).unwrap().is_some());
        assert_eq!(
            store
                .get_symbol_postings("parse")
                .unwrap()
                .iter()
                .map(|p| p.symbol_id)
                .collect::<Vec<_>>(),
            vec![SymbolId(20)]
        );
        assert_eq!(
            store.get_trigram_postings(*b"par").unwrap(),
            vec![SymbolId(20)]
        );
        assert_eq!(
            store
                .get_anchor_postings("boom")
                .unwrap()
                .iter()
                .map(|p| p.anchor_id)
                .collect::<Vec<_>>(),
            vec![AnchorId(200)]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_same_path_replaces_stale_symbols() {
        let dir = unique_temp_dir("overwrite");
        let mut store = TurboStore::open(&dir).unwrap();
        store
            .upsert_file_index(sample_batch(
                1, "src/a.rs", 10, "old_fn", 100, "old", *b"old",
            ))
            .unwrap();
        store
            .upsert_file_index(sample_batch(
                1, "src/a.rs", 11, "new_fn", 101, "new", *b"new",
            ))
            .unwrap();

        assert!(store.get_symbol(SymbolId(10)).unwrap().is_none());
        assert!(store.get_symbol(SymbolId(11)).unwrap().is_some());
        assert!(store.get_symbol_postings("old").unwrap().is_empty());
        assert_eq!(store.get_symbol_postings("new").unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn put_edges_maintains_reverse_adjacency() {
        let dir = unique_temp_dir("edges");
        let mut store = TurboStore::open(&dir).unwrap();
        let e1 = GraphEdge {
            from: SymbolId(1),
            to: SymbolId(2),
            kind: EdgeKind::Calls,
        };
        let e2 = GraphEdge {
            from: SymbolId(1),
            to: SymbolId(3),
            kind: EdgeKind::References,
        };
        store.put_edges(SymbolId(1), &[e1, e2]).unwrap();
        assert_eq!(store.get_outgoing_edges(SymbolId(1)).unwrap().len(), 2);
        assert_eq!(store.get_incoming_edges(SymbolId(2)).unwrap(), vec![e1]);
        assert_eq!(store.get_incoming_edges(SymbolId(3)).unwrap(), vec![e2]);

        // Overwrite keeping only e2; reverse edge on SymbolId(2) must be cleared.
        store.put_edges(SymbolId(1), &[e2]).unwrap();
        assert!(store.get_incoming_edges(SymbolId(2)).unwrap().is_empty());
        assert_eq!(store.get_incoming_edges(SymbolId(3)).unwrap(), vec![e2]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunked_postings_exceed_64kib_and_delete_cleanly() {
        let dir = unique_temp_dir("chunked");
        {
            let mut store = TurboStore::open(&dir).unwrap();
            let mut batch = sample_batch(1, "src/big.rs", 0, "huge", 0, "hot", *b"hot");
            batch.symbol_postings = (0..10_500u32)
                .map(|i| {
                    (
                        "hot".to_string(),
                        Posting {
                            symbol_id: SymbolId(i),
                            field_mask: 1,
                            term_freq: 1,
                        },
                    )
                })
                .collect();
            store.upsert_file_index(batch).unwrap();
            store.flush().unwrap();
        }
        {
            let store = TurboStore::open(&dir).unwrap();
            assert_eq!(store.get_symbol_postings("hot").unwrap().len(), 10_500);
            store.del_chunked(&token_key(b"inv:", "hot")).unwrap();
            assert!(store.get_symbol_postings("hot").unwrap().is_empty());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_keys_and_missing_lookups_are_safe() {
        let dir = unique_temp_dir("long_keys");
        let mut store = TurboStore::open(&dir).unwrap();
        let long_path = format!("src/{}.rs", "a".repeat(320));
        let long_tok = "t".repeat(320);
        store
            .upsert_file_index(sample_batch(
                1, &long_path, 5, "long", 9, &long_tok, *b"lon",
            ))
            .unwrap();

        assert!(store.get_file_by_path(&long_path).unwrap().is_some());
        assert_eq!(store.get_symbol_postings(&long_tok).unwrap().len(), 1);

        // Negative cases.
        assert!(store.remove_file(FileId(999)).is_ok());
        assert!(store.get_file_by_path("missing.rs").unwrap().is_none());
        assert!(store.get_symbol(SymbolId(999)).unwrap().is_none());
        assert!(store.get_anchor(AnchorId(999)).unwrap().is_none());
        assert!(store.get_symbol_postings("missing").unwrap().is_empty());
        assert!(store.get_trigram_postings(*b"zzz").unwrap().is_empty());
        assert!(store.get_anchor_postings("missing").unwrap().is_empty());
        assert!(store.get_outgoing_edges(SymbolId(999)).unwrap().is_empty());
        assert!(store.get_incoming_edges(SymbolId(999)).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_index_empty_is_noop() {
        let dir = unique_temp_dir("bulk_empty");
        let mut store = TurboStore::open(&dir).unwrap();
        assert!(store.bulk_index(Vec::new()).is_ok());
        assert!(store.list_files().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_index_multiple_files_persists_across_reopen() {
        let dir = unique_temp_dir("bulk_multi");
        {
            let mut store = TurboStore::open(&dir).unwrap();
            let batches = vec![
                sample_batch(1, "src/a.rs", 10, "parse_a", 100, "parse", *b"par"),
                sample_batch(2, "src/b.rs", 20, "parse_b", 200, "parse", *b"par"),
                sample_batch(3, "src/c.rs", 30, "build_c", 300, "build", *b"bui"),
            ];
            store.bulk_index(batches).unwrap();
            store.flush().unwrap();
        }
        {
            let store = TurboStore::open(&dir).unwrap();
            assert_eq!(store.list_files().unwrap().len(), 3);
            assert!(store.get_file_by_path("src/a.rs").unwrap().is_some());
            assert!(store.get_file_by_path("src/b.rs").unwrap().is_some());
            assert!(store.get_file_by_path("src/c.rs").unwrap().is_some());
            assert!(store.get_symbol(SymbolId(10)).unwrap().is_some());
            assert!(store.get_symbol(SymbolId(20)).unwrap().is_some());
            assert!(store.get_symbol(SymbolId(30)).unwrap().is_some());
            assert!(store.get_anchor(AnchorId(100)).unwrap().is_some());
            assert!(store.get_anchor(AnchorId(200)).unwrap().is_some());
            assert!(store.get_anchor(AnchorId(300)).unwrap().is_some());
            assert_eq!(store.get_symbol_postings("parse").unwrap().len(), 2);
            assert_eq!(store.get_symbol_postings("build").unwrap().len(), 1);
            assert_eq!(
                store.get_trigram_postings(*b"par").unwrap(),
                vec![SymbolId(10), SymbolId(20)]
            );
            assert_eq!(
                store.get_trigram_postings(*b"bui").unwrap(),
                vec![SymbolId(30)]
            );
            assert_eq!(store.get_anchor_postings("boom").unwrap().len(), 3);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_index_merges_and_replaces_existing_file_without_ghosts() {
        let dir = unique_temp_dir("bulk_replace");
        let mut store = TurboStore::open(&dir).unwrap();
        store
            .upsert_file_index(sample_batch(
                1, "src/a.rs", 10, "old_a", 100, "old_tok", *b"old",
            ))
            .unwrap();
        store
            .upsert_file_index(sample_batch(
                2, "src/b.rs", 20, "keep_b", 200, "shared", *b"sha",
            ))
            .unwrap();

        let batches = vec![
            sample_batch(1, "src/a.rs", 11, "new_a", 101, "shared", *b"sha"),
            sample_batch(3, "src/c.rs", 30, "new_c", 300, "shared", *b"sha"),
        ];
        store.bulk_index(batches).unwrap();

        assert_eq!(store.list_files().unwrap().len(), 3);
        assert!(store.get_symbol(SymbolId(10)).unwrap().is_none());
        assert!(store.get_anchor(AnchorId(100)).unwrap().is_none());
        assert!(store.get_symbol_postings("old_tok").unwrap().is_empty());
        assert!(store.get_trigram_postings(*b"old").unwrap().is_empty());
        assert_eq!(store.get_symbol_postings("shared").unwrap().len(), 3);
        assert_eq!(
            store.get_trigram_postings(*b"sha").unwrap(),
            vec![SymbolId(11), SymbolId(20), SymbolId(30)]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_same_file_groups_repeated_token_and_trigram() {
        let dir = unique_temp_dir("group_single");
        let mut store = TurboStore::open(&dir).unwrap();
        let mut batch = sample_batch(1, "src/dup.rs", 0, "sym_0", 0, "common", *b"com");
        batch.symbol_postings = (0..10u32)
            .map(|i| {
                (
                    "common".to_string(),
                    Posting {
                        symbol_id: SymbolId(i),
                        field_mask: 1,
                        term_freq: 1,
                    },
                )
            })
            .collect();
        batch.trigram_postings = (0..10u32).map(|i| (*b"com", SymbolId(i))).collect();

        store.upsert_file_index(batch).unwrap();

        let postings = store.get_symbol_postings("common").unwrap();
        assert_eq!(postings.len(), 10);
        let tris = store.get_trigram_postings(*b"com").unwrap();
        assert_eq!(tris.len(), 10);
        for i in 0..10u32 {
            assert_eq!(postings[i as usize].symbol_id, SymbolId(i));
            assert_eq!(tris[i as usize], SymbolId(i));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn dir_size_bytes(dir: &Path) -> u64 {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    total += dir_size_bytes(&path);
                } else if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
            }
        }
        total
    }

    fn read_peak_rss_mib() -> String {
        #[cfg(target_os = "linux")]
        {
            if let Ok(status) = fs::read_to_string("/proc/self/status") {
                for line in status.lines() {
                    if let Some(rest) = line.strip_prefix("VmHWM:")
                        && let Some(kb_str) = rest.split_whitespace().next()
                        && let Ok(kb) = kb_str.parse::<f64>()
                    {
                        return format!("{:.2}", kb / 1024.0);
                    }
                }
            }
            "N/A".to_string()
        }
        #[cfg(not(target_os = "linux"))]
        {
            "N/A".to_string()
        }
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

        // 800 Rust files (mod_0..mod_799), files 0..15 act as hubs imported by many leaves.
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
                     \x20   if input.is_empty() {{ return Err(\"invalid config error_{i}_{k}\"); }}\n\
                     \x20   Ok(input.len() + {k})\n\
                     }}\n"
                ));
            }
            fs::write(rs_dir.join(format!("mod_{i}.rs")), s).unwrap();
        }

        // 500 TypeScript/TSX files.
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
                     \x20 return <div data-route=\"/api/v1/item_{i}_{k}\">{{props.label}} ui_{i}_{k}</div>;\n\
                     }}\n"
                ));
            }
            fs::write(ts_dir.join(format!("comp_{i}.tsx")), s).unwrap();
        }

        // 400 Python files.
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

        // 300 HTML files.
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
    fn scale_stress_2000_files() {
        use std::time::Instant;

        use crate::extract;
        use crate::index;
        use crate::io;
        use crate::types::RawAnchorOwner;

        let root_guard = TempDirGuard(unique_temp_dir("stress2k_repo"));
        let store_guard = TempDirGuard(unique_temp_dir("stress2k_db"));
        let repo_root = &root_guard.0;
        let db_dir = &store_guard.0;

        generate_stress_repo(repo_root);

        let cold_t = Instant::now();

        let walk_t = Instant::now();
        let discovered = io::walk_repo(repo_root).unwrap();
        let walk_ms = walk_t.elapsed().as_millis();
        assert_eq!(discovered.len(), 2_000, "expected 2000 discovered files");

        let read_t = Instant::now();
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
        let read_ms = read_t.elapsed().as_millis();

        let extract_t = Instant::now();
        let extracted = extract::extract_batch_parallel(&inputs);
        let extract_ms = extract_t.elapsed().as_millis();

        let prep_t = Instant::now();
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

            let (sym_postings, trigrams) = index::build_symbol_postings(rel_path, &symbols);
            let anchor_postings = index::build_anchor_postings(&anchors);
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
                symbol_postings: sym_postings,
                trigram_postings: trigrams,
                anchor_postings,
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
        let _centrality = index::compute_file_centrality(&import_inputs);
        let index_prep_ms = prep_t.elapsed().as_millis();

        let hub_path = "src/mod_0.rs".to_string();
        let remove_path = "src/mod_199.rs".to_string();
        let hub_fid = store_batches
            .iter()
            .find(|b| b.file.path == hub_path)
            .unwrap()
            .file
            .id;
        let remove_fid = store_batches
            .iter()
            .find(|b| b.file.path == remove_path)
            .unwrap()
            .file
            .id;

        let open_t = Instant::now();
        let mut store = TurboStore::open_with_estimate(db_dir, discovered.len()).unwrap();
        let open_ms = open_t.elapsed().as_millis();

        let bulk_t = Instant::now();
        store.bulk_index(store_batches).unwrap();
        let bulk_index_ms = bulk_t.elapsed().as_millis();

        let flush_t = Instant::now();
        store.flush().unwrap();
        let flush_ms = flush_t.elapsed().as_millis();

        let total_cold_ms = cold_t.elapsed().as_millis();
        eprintln!(
            "cold_phases: symbols={next_sym_id} anchors={next_anc_id} \
             walk_ms={walk_ms} read_ms={read_ms} extract_ms={extract_ms} \
             index_prep_ms={index_prep_ms} open_ms={open_ms} \
             bulk_index_ms={bulk_index_ms} flush_ms={flush_ms} total_cold_ms={total_cold_ms}"
        );

        // Single-file incremental re-index on a hub file.
        let new_hub_sym_id = SymbolId(next_sym_id);
        let new_hub_anc_id = AnchorId(next_anc_id);
        let updated_hub_src =
            b"/// Updated hub.\npub fn updated_hub_sentinel() -> &'static str { \"hub_ok\" }\n";
        let hub_ext = extract::extract_file(Language::Rust, &hub_path, updated_hub_src).unwrap();
        let hub_syms: Vec<Symbol> = hub_ext
            .symbols
            .into_iter()
            .map(|raw| Symbol {
                id: new_hub_sym_id,
                file_id: hub_fid,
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
            })
            .collect();
        let hub_ancs: Vec<Anchor> = hub_ext
            .anchors
            .into_iter()
            .map(|raw| Anchor {
                id: new_hub_anc_id,
                file_id: hub_fid,
                owner: AnchorOwner::Symbol(new_hub_sym_id),
                scope: raw.scope,
                text: raw.text,
                line: raw.line,
            })
            .collect();
        let (hub_sp, hub_tri) = index::build_symbol_postings(&hub_path, &hub_syms);
        let hub_ap = index::build_anchor_postings(&hub_ancs);
        let hub_batch = FileIndexBatch {
            file: FileMeta {
                id: hub_fid,
                path: hub_path.clone(),
                language: Language::Rust,
                content_hash: io::hash_content(updated_hub_src),
                modified_unix_secs: 1_700_000_001,
                size_bytes: updated_hub_src.len() as u64,
            },
            symbols: hub_syms,
            anchors: hub_ancs,
            symbol_postings: hub_sp,
            trigram_postings: hub_tri,
            anchor_postings: hub_ap,
        };

        let reindex_t = Instant::now();
        store.upsert_file_index(hub_batch).unwrap();
        store.flush().unwrap();
        let single_file_reindex_us = reindex_t.elapsed().as_micros();

        // Single-file remove + flush.
        let remove_t = Instant::now();
        store.remove_file(remove_fid).unwrap();
        store.flush().unwrap();
        let single_file_remove_us = remove_t.elapsed().as_micros();

        // 200 mixed hot + rare query lookups.
        let mut query_latencies_us = Vec::with_capacity(200);
        let hot_tokens = ["handler", "config", "render", "parse"];
        let rare_tokens = ["updated_hub_sentinel", "handler_42_3", "config_150_7"];
        for i in 0..200usize {
            let t = Instant::now();
            if i % 3 == 0 {
                let tok = hot_tokens[i % hot_tokens.len()];
                let _ = store.get_symbol_postings(tok).unwrap();
            } else if i % 3 == 1 {
                let tri = match i % 4 {
                    0 => *b"han",
                    1 => *b"con",
                    2 => *b"ren",
                    _ => *b"par",
                };
                let _ = store.get_trigram_postings(tri).unwrap();
            } else {
                let tok = rare_tokens[i % rare_tokens.len()];
                let _ = store.get_symbol_postings(tok).unwrap();
                let _ = store.get_anchor_postings("error").unwrap();
            }
            query_latencies_us.push(t.elapsed().as_micros());
        }
        query_latencies_us.sort_unstable();
        let hot_query_p50_us = query_latencies_us[100];
        let hot_query_p95_us = query_latencies_us[190];

        drop(store);

        let db_size_mib = dir_size_bytes(db_dir) as f64 / (1024.0 * 1024.0);
        let peak_rss_mib = read_peak_rss_mib();

        // Reopen from disk and verify correctness + zero stale ghosts.
        let reopened = TurboStore::open_with_estimate(db_dir, 2_000).unwrap();
        assert_eq!(reopened.list_files().unwrap().len(), 1_999);
        assert!(reopened.get_file_by_path(&remove_path).unwrap().is_none());
        assert!(reopened.get_symbol(new_hub_sym_id).unwrap().is_some());
        let sentinel_postings = reopened.get_symbol_postings("sentinel").unwrap();
        assert!(
            sentinel_postings
                .iter()
                .any(|p| p.symbol_id == new_hub_sym_id),
            "expected postings for 'sentinel' to contain new_hub_sym_id"
        );
        assert!(
            reopened
                .get_symbol_postings("handler_0_0")
                .unwrap()
                .is_empty()
        );
        assert!(
            reopened
                .get_symbol_postings("handler_199_0")
                .unwrap()
                .is_empty()
        );
        assert!(reopened.get_symbol_postings("handler").unwrap().len() > 1_000);
        assert!(!reopened.get_anchor_postings("heading").unwrap().is_empty());

        eprintln!(
            "scale_stress_2000_files: symbols={next_sym_id} anchors={next_anc_id}\n\
             \x20 walk_ms={walk_ms} read_ms={read_ms} extract_ms={extract_ms} index_prep_ms={index_prep_ms}\n\
             \x20 open_ms={open_ms} bulk_index_ms={bulk_index_ms} flush_ms={flush_ms} total_cold_ms={total_cold_ms}\n\
             \x20 single_file_reindex_us={single_file_reindex_us} single_file_remove_us={single_file_remove_us}\n\
             \x20 hot_query_p50_us={hot_query_p50_us} hot_query_p95_us={hot_query_p95_us}\n\
             \x20 db_size_mib={db_size_mib:.2} peak_rss_mib={peak_rss_mib}"
        );

        #[cfg(not(debug_assertions))]
        {
            assert!(
                total_cold_ms < 2_000,
                "cold index exceeded 2s budget: {total_cold_ms} ms"
            );
            assert!(
                single_file_reindex_us < 10_000,
                "single-file reindex exceeded 10ms budget: {single_file_reindex_us} us"
            );
            assert!(
                hot_query_p95_us < 1_000,
                "hot query p95 exceeded 1ms budget: {hot_query_p95_us} us"
            );
        }
    }

    #[test]
    fn centrality_persists_across_reopen_and_preserves_repo_map_order() {
        use crate::search::{RepoMapRequest, SearchEngine};

        let dir = unique_temp_dir("centrality");
        {
            let mut store = TurboStore::open(&dir).unwrap();
            let leaf = sample_batch(1, "src/leaf.rs", 10, "leaf_fn", 100, "leaf", *b"lea");
            let hub = sample_batch(2, "src/hub.rs", 20, "hub_fn", 101, "hub", *b"hub");
            store.upsert_file_index(leaf).unwrap();
            store.upsert_file_index(hub).unwrap();
            let scores = vec![(FileId(1), 0.1_f32), (FileId(2), 0.9_f32)];
            store.put_centrality(&scores).unwrap();
            store.flush().unwrap();
        }
        {
            let store = TurboStore::open(&dir).unwrap();
            assert_eq!(
                store.get_centrality().unwrap(),
                vec![(FileId(1), 0.1_f32), (FileId(2), 0.9_f32)]
            );
            let engine = SearchEngine::from_store(&store).unwrap();
            let map = engine
                .get_repo_map(
                    &store,
                    &RepoMapRequest {
                        path_prefix: None,
                        max_tokens: 1_000,
                        include_tests: false,
                    },
                )
                .unwrap();
            let hub_pos = map.rendered.find("src/hub.rs").unwrap();
            let leaf_pos = map.rendered.find("src/leaf.rs").unwrap();
            assert!(hub_pos < leaf_pos);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn get_file_hit_and_miss() {
        let dir = unique_temp_dir("get_file");
        let mut store = TurboStore::open(&dir).unwrap();
        let batch = sample_batch(7, "src/item.rs", 70, "item_fn", 700, "item", *b"ite");
        let expected = batch.file.clone();
        store.upsert_file_index(batch).unwrap();
        store.flush().unwrap();

        assert_eq!(store.get_file(FileId(7)).unwrap(), Some(expected));
        assert_eq!(store.get_file(FileId(999)).unwrap(), None);

        drop(store);
        let _ = fs::remove_dir_all(&dir);
    }
}
