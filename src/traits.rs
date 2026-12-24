//! Core internal traits decoupling extraction and storage from orchestration.
//!
//! `LanguageExtractor` implementations must be stateless and thread-safe (`Send + Sync`) so
//! batch extraction can fan out across worker threads with `std::thread::scope`.

#![allow(dead_code)] // Remove once consumers are wired.

use crate::error::Result;
use crate::types::{
    Anchor, AnchorId, AnchorPosting, ExtractedFile, FileId, FileIndexBatch, FileMeta, GraphEdge,
    Language, Posting, Symbol, SymbolId,
};

/// Extracts symbols, anchors, and imports from a single source buffer.
///
/// `source` is raw bytes (may be invalid UTF-8); implementations must not panic on malformed
/// syntax or truncated buffers. Line numbers in the returned `ExtractedFile` are 0-based `u32`.
pub(crate) trait LanguageExtractor: Send + Sync {
    fn language(&self) -> Language;
    fn extensions(&self) -> &'static [&'static str];
    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile>;
}

/// Persistent index storage contract for files, symbols, anchors, postings, and graph edges.
pub(crate) trait StorageEngine {
    fn upsert_file_index(&mut self, batch: FileIndexBatch) -> Result<()>;
    fn bulk_index(&mut self, batches: Vec<FileIndexBatch>) -> Result<()>;
    fn remove_file(&mut self, file_id: FileId) -> Result<()>;
    fn list_files(&self) -> Result<Vec<FileMeta>>;
    fn get_file(&self, id: FileId) -> Result<Option<FileMeta>>;
    fn get_file_by_path(&self, path: &str) -> Result<Option<FileMeta>>;
    fn get_symbol(&self, id: SymbolId) -> Result<Option<Symbol>>;
    fn get_file_symbols(&self, file_id: FileId) -> Result<Vec<Symbol>>;
    fn get_anchor(&self, id: AnchorId) -> Result<Option<Anchor>>;
    fn get_symbol_postings(&self, token: &str) -> Result<Vec<Posting>>;
    fn get_trigram_postings(&self, trigram: [u8; 3]) -> Result<Vec<SymbolId>>;
    fn get_anchor_postings(&self, token: &str) -> Result<Vec<AnchorPosting>>;
    fn put_edges(&mut self, from: SymbolId, edges: &[GraphEdge]) -> Result<()>;
    fn get_outgoing_edges(&self, id: SymbolId) -> Result<Vec<GraphEdge>>;
    fn get_incoming_edges(&self, id: SymbolId) -> Result<Vec<GraphEdge>>;
    fn put_centrality(&mut self, scores: &[(FileId, f32)]) -> Result<()>;
    fn get_centrality(&self) -> Result<Vec<(FileId, f32)>>;
    fn flush(&mut self) -> Result<()>;
}
