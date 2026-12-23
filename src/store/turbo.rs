//! Persistent `StorageEngine` backed by `turbofox::TurboFox`.
//!
//! Enforces TurboFox's key (`1..=255` B) and value (`<= 65_535` B) bounds by hashing long tokens
//! into `h:<16-hex>` keys and transparently chunking values above `CHUNK_SIZE` bytes.
//! Uses `SyncMode::Manual` so bulk writes remain in memory until `flush()` is called.

use std::collections::{BTreeMap, BTreeSet, HashSet};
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
    /// Opens or creates a TurboFox database in `dir` using manual sync mode,
    /// in-memory `DBufSlotCache`, and a default capacity hint to avoid repeated mmap growth.
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        let hint = CapacityHint::new().with_kv(16_384, 16, 128);
        let cfg = TurboCfg::manual(dir)
            .with_lookup_cache(true)
            .with_capacity_hint(hint);
        let db = TurboFox::open_or_create(cfg).map_err(map_turbo_err)?;
        Ok(Self { db })
    }

    /// Returns metadata for all currently indexed files in ascending `FileId` order.
    #[allow(dead_code)]
    pub(crate) fn list_files(&self) -> Result<Vec<FileMeta>> {
        let file_ids = self.load_meta_files()?;
        let mut out = Vec::with_capacity(file_ids.len());
        for id in file_ids {
            if let Some(raw) = self.db.get(&id_key(b"f:", id)).map_err(map_turbo_err)? {
                out.push(codec::decode_file_meta(&raw)?);
            }
        }
        Ok(out)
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

    fn load_string_list(&self, key: &[u8]) -> Result<Vec<String>> {
        match self.get_chunked(key)? {
            Some(raw) => codec::decode_string_vec(&raw),
            None => Ok(Vec::new()),
        }
    }

    fn load_trigram_list(&self, key: &[u8]) -> Result<Vec<[u8; 3]>> {
        match self.get_chunked(key)? {
            Some(raw) => codec::decode_trigram_vec(&raw),
            None => Ok(Vec::new()),
        }
    }
}

impl StorageEngine for TurboStore {
    fn upsert_file_index(&mut self, batch: FileIndexBatch) -> Result<()> {
        let fid = batch.file.id;
        if self.get_raw(&id_key(b"f:", fid.0))?.is_some() {
            self.remove_file(fid)?;
        }
        if let Some(existing) = self.get_file_by_path(&batch.file.path)? {
            self.remove_file(existing.id)?;
        }

        // Persist FileMeta and collision-safe path bucket entry.
        self.set_raw(
            &id_key(b"f:", fid.0),
            &codec::encode_file_meta(&batch.file)?,
        )?;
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

        // Store symbols and forward symbol list.
        let mut sym_ids = Vec::with_capacity(batch.symbols.len());
        for sym in &batch.symbols {
            self.set_raw(&id_key(b"s:", sym.id.0), &codec::encode_symbol(sym)?)?;
            sym_ids.push(sym.id.0);
        }
        sym_ids.sort_unstable();
        sym_ids.dedup();
        self.put_chunked(&id_key(b"fs:", fid.0), &codec::encode_u32_vec(&sym_ids)?)?;

        // Store anchors and forward anchor list.
        let mut anc_ids = Vec::with_capacity(batch.anchors.len());
        for anc in &batch.anchors {
            self.set_raw(&id_key(b"a:", anc.id.0), &codec::encode_anchor(anc)?)?;
            anc_ids.push(anc.id.0);
        }
        anc_ids.sort_unstable();
        anc_ids.dedup();
        self.put_chunked(&id_key(b"fa:", fid.0), &codec::encode_u32_vec(&anc_ids)?)?;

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
        self.put_chunked(
            &id_key(b"ft:", fid.0),
            &codec::encode_string_vec(&touched_sym_tokens)?,
        )?;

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
        self.put_chunked(
            &id_key(b"fg:", fid.0),
            &codec::encode_trigram_vec(&touched_trigrams)?,
        )?;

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
        self.put_chunked(
            &id_key(b"fat:", fid.0),
            &codec::encode_string_vec(&touched_anc_tokens)?,
        )?;

        Ok(())
    }

    fn bulk_index(&mut self, batches: Vec<FileIndexBatch>) -> Result<()> {
        if batches.is_empty() {
            return Ok(());
        }

        // Remove any existing entries colliding on FileId or path before aggregating.
        for batch in &batches {
            let fid = batch.file.id;
            if self.get_raw(&id_key(b"f:", fid.0))?.is_some() {
                self.remove_file(fid)?;
            }
            if let Some(existing) = self.get_file_by_path(&batch.file.path)? {
                self.remove_file(existing.id)?;
            }
        }

        let mut new_file_ids: Vec<u32> = Vec::with_capacity(batches.len());
        let mut path_buckets: BTreeMap<Vec<u8>, Vec<(String, FileId)>> = BTreeMap::new();
        let mut sym_by_tok: BTreeMap<String, Vec<Posting>> = BTreeMap::new();
        let mut tri_by_key: BTreeMap<[u8; 3], Vec<u32>> = BTreeMap::new();
        let mut anc_by_tok: BTreeMap<String, Vec<AnchorPosting>> = BTreeMap::new();

        for batch in batches {
            let fid = batch.file.id;
            new_file_ids.push(fid.0);

            self.set_raw(
                &id_key(b"f:", fid.0),
                &codec::encode_file_meta(&batch.file)?,
            )?;
            let pb_key = path_bucket_key(&batch.file.path);
            path_buckets
                .entry(pb_key)
                .or_default()
                .push((batch.file.path, fid));

            let mut sym_ids = Vec::with_capacity(batch.symbols.len());
            for sym in &batch.symbols {
                self.set_raw(&id_key(b"s:", sym.id.0), &codec::encode_symbol(sym)?)?;
                sym_ids.push(sym.id.0);
            }
            sym_ids.sort_unstable();
            sym_ids.dedup();
            self.put_chunked(&id_key(b"fs:", fid.0), &codec::encode_u32_vec(&sym_ids)?)?;

            let mut anc_ids = Vec::with_capacity(batch.anchors.len());
            for anc in &batch.anchors {
                self.set_raw(&id_key(b"a:", anc.id.0), &codec::encode_anchor(anc)?)?;
                anc_ids.push(anc.id.0);
            }
            anc_ids.sort_unstable();
            anc_ids.dedup();
            self.put_chunked(&id_key(b"fa:", fid.0), &codec::encode_u32_vec(&anc_ids)?)?;

            let mut touched_sym_tokens: BTreeSet<String> = BTreeSet::new();
            for (tok, posting) in batch.symbol_postings {
                touched_sym_tokens.insert(tok.clone());
                sym_by_tok.entry(tok).or_default().push(posting);
            }
            let touched_sym_vec: Vec<String> = touched_sym_tokens.into_iter().collect();
            self.put_chunked(
                &id_key(b"ft:", fid.0),
                &codec::encode_string_vec(&touched_sym_vec)?,
            )?;

            let mut touched_trigrams: BTreeSet<[u8; 3]> = BTreeSet::new();
            for (tri, sym_id) in batch.trigram_postings {
                touched_trigrams.insert(tri);
                tri_by_key.entry(tri).or_default().push(sym_id.0);
            }
            let touched_tri_vec: Vec<[u8; 3]> = touched_trigrams.into_iter().collect();
            self.put_chunked(
                &id_key(b"fg:", fid.0),
                &codec::encode_trigram_vec(&touched_tri_vec)?,
            )?;

            let mut touched_anc_tokens: BTreeSet<String> = BTreeSet::new();
            for (tok, posting) in batch.anchor_postings {
                touched_anc_tokens.insert(tok.clone());
                anc_by_tok.entry(tok).or_default().push(posting);
            }
            let touched_anc_vec: Vec<String> = touched_anc_tokens.into_iter().collect();
            self.put_chunked(
                &id_key(b"fat:", fid.0),
                &codec::encode_string_vec(&touched_anc_vec)?,
            )?;
        }

        // Write each path bucket key exactly once.
        for (pb_key, entries) in path_buckets {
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

        // Update sorted active file ID list once.
        let mut file_ids = self.load_meta_files()?;
        file_ids.extend(new_file_ids);
        file_ids.sort_unstable();
        file_ids.dedup();
        self.save_meta_files(&file_ids)?;

        // Write each unique inv:* key exactly once.
        for (tok, mut new_postings) in sym_by_tok {
            let key = token_key(b"inv:", &tok);
            let mut merged = self.get_symbol_postings(&tok)?;
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.symbol_id, p.field_mask, p.term_freq));
            merged.dedup_by_key(|p| p.symbol_id);
            self.put_chunked(&key, &codec::encode_postings(&merged)?)?;
        }

        // Write each unique tri:* key exactly once.
        for (tri, mut new_ids) in tri_by_key {
            let key = trigram_key(tri);
            let mut merged = self.load_u32_list(&key)?;
            merged.append(&mut new_ids);
            merged.sort_unstable();
            merged.dedup();
            self.put_chunked(&key, &codec::encode_u32_vec(&merged)?)?;
        }

        // Write each unique anc:* key exactly once.
        for (tok, mut new_postings) in anc_by_tok {
            let key = token_key(b"anc:", &tok);
            let mut merged = self.get_anchor_postings(&tok)?;
            merged.append(&mut new_postings);
            merged.sort_by_key(|p| (p.anchor_id, p.term_freq));
            merged.dedup_by_key(|p| p.anchor_id);
            self.put_chunked(&key, &codec::encode_anchor_postings(&merged)?)?;
        }

        Ok(())
    }

    fn remove_file(&mut self, file_id: FileId) -> Result<()> {
        let f_key = id_key(b"f:", file_id.0);
        let Some(meta_raw) = self.get_raw(&f_key)? else {
            return Ok(());
        };
        let meta = codec::decode_file_meta(&meta_raw)?;

        let fs_key = id_key(b"fs:", file_id.0);
        let fa_key = id_key(b"fa:", file_id.0);
        let ft_key = id_key(b"ft:", file_id.0);
        let fg_key = id_key(b"fg:", file_id.0);
        let fat_key = id_key(b"fat:", file_id.0);

        let sym_ids = self.load_u32_list(&fs_key)?;
        let anc_ids = self.load_u32_list(&fa_key)?;
        let sym_tokens = self.load_string_list(&ft_key)?;
        let trigrams = self.load_trigram_list(&fg_key)?;
        let anc_tokens = self.load_string_list(&fat_key)?;

        let sym_set: HashSet<u32> = sym_ids.iter().copied().collect();
        let anc_set: HashSet<u32> = anc_ids.iter().copied().collect();

        for sid in &sym_ids {
            self.remove_edges_for_symbol(SymbolId(*sid))?;
            self.del_raw(&id_key(b"s:", *sid))?;
        }
        for aid in &anc_ids {
            self.del_raw(&id_key(b"a:", *aid))?;
        }

        for tok in sym_tokens {
            let key = token_key(b"inv:", &tok);
            let mut postings = self.get_symbol_postings(&tok)?;
            postings.retain(|p| !sym_set.contains(&p.symbol_id.0));
            if postings.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_postings(&postings)?)?;
            }
        }

        for tri in trigrams {
            let key = trigram_key(tri);
            let mut ids = self.load_u32_list(&key)?;
            ids.retain(|id| !sym_set.contains(id));
            if ids.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_u32_vec(&ids)?)?;
            }
        }

        for tok in anc_tokens {
            let key = token_key(b"anc:", &tok);
            let mut postings = self.get_anchor_postings(&tok)?;
            postings.retain(|p| !anc_set.contains(&p.anchor_id.0));
            if postings.is_empty() {
                self.del_chunked(&key)?;
            } else {
                self.put_chunked(&key, &codec::encode_anchor_postings(&postings)?)?;
            }
        }

        let pb_key = path_bucket_key(&meta.path);
        if let Some(pb_raw) = self.get_chunked(&pb_key)? {
            let mut bucket = codec::decode_path_bucket(&pb_raw)?;
            bucket.retain(|(p, id)| !(p == &meta.path && *id == file_id));
            if bucket.is_empty() {
                self.del_chunked(&pb_key)?;
            } else {
                self.put_chunked(&pb_key, &codec::encode_path_bucket(&bucket)?)?;
            }
        }

        let mut file_ids = self.load_meta_files()?;
        file_ids.retain(|id| *id != file_id.0);
        self.save_meta_files(&file_ids)?;

        self.del_raw(&f_key)?;
        self.del_chunked(&fs_key)?;
        self.del_chunked(&fa_key)?;
        self.del_chunked(&ft_key)?;
        self.del_chunked(&fg_key)?;
        self.del_chunked(&fat_key)?;
        Ok(())
    }

    fn get_file_by_path(&self, path: &str) -> Result<Option<FileMeta>> {
        let Some(pb_raw) = self.get_chunked(&path_bucket_key(path))? else {
            return Ok(None);
        };
        let bucket = codec::decode_path_bucket(&pb_raw)?;
        for (p, file_id) in bucket {
            if p == path {
                return match self.get_raw(&id_key(b"f:", file_id.0))? {
                    Some(raw) => Ok(Some(codec::decode_file_meta(&raw)?)),
                    None => Ok(None),
                };
            }
        }
        Ok(None)
    }

    fn get_symbol(&self, id: SymbolId) -> Result<Option<Symbol>> {
        match self.get_raw(&id_key(b"s:", id.0))? {
            Some(raw) => Ok(Some(codec::decode_symbol(&raw)?)),
            None => Ok(None),
        }
    }

    fn get_file_symbols(&self, file_id: FileId) -> Result<Vec<Symbol>> {
        let ids = self.load_u32_list(&id_key(b"fs:", file_id.0))?;
        let mut out = Vec::with_capacity(ids.len());
        for sid in ids {
            if let Some(sym) = self.get_symbol(SymbolId(sid))? {
                out.push(sym);
            }
        }
        Ok(out)
    }

    fn get_anchor(&self, id: AnchorId) -> Result<Option<Anchor>> {
        match self.get_raw(&id_key(b"a:", id.0))? {
            Some(raw) => Ok(Some(codec::decode_anchor(&raw)?)),
            None => Ok(None),
        }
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
}
