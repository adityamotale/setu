//! Shared domain types and compact index identifiers.
//!
//! All line numbers are 0-based `u32` coordinates and byte offsets are `u32` into the raw source
//! buffer (capped at `MAX_FILE_BYTES`). Raw extraction types (`RawSymbol`, `RawAnchor`) omit
//! assigned IDs until the indexer inserts them into storage.

#![allow(dead_code)] // Remove once consumers are wired.

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct FileId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct SymbolId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct AnchorId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Language {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Html,
    Css,
    Dart,
    Yaml,
    Toml,
    Json,
    Sql,
    Markdown,
    Go,
    Env,
    Shell,
    Svelte,
    Vue,
    Proto,
    C,
    Cpp,
    Makefile,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileMeta {
    pub(crate) id: FileId,
    pub(crate) path: String,
    pub(crate) language: Language,
    pub(crate) content_hash: u64,
    pub(crate) modified_unix_secs: u64,
    pub(crate) size_bytes: u64,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SymbolKind {
    Function,
    Method,
    Struct,
    Class,
    Enum,
    Trait,
    Interface,
    TypeAlias,
    Const,
    Static,
    Module,
    Component,
    Macro,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub(crate) id: SymbolId,
    pub(crate) file_id: FileId,
    pub(crate) name: String,
    pub(crate) qualified_name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) start_byte: u32,
    pub(crate) end_byte: u32,
    pub(crate) signature: String,
    pub(crate) docstring: String,
    pub(crate) is_test: bool,
    pub(crate) is_public: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AnchorScope {
    UiText,
    I18n,
    Route,
    ConfigEnv,
    ErrorMsg,
    Docs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AnchorOwner {
    Symbol(SymbolId),
    Structural(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub(crate) id: AnchorId,
    pub(crate) file_id: FileId,
    pub(crate) owner: AnchorOwner,
    pub(crate) scope: AnchorScope,
    pub(crate) text: String,
    pub(crate) line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RawAnchorOwner {
    SymbolIndex(usize),
    Structural(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawSymbol {
    pub(crate) name: String,
    pub(crate) qualified_name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) start_byte: u32,
    pub(crate) end_byte: u32,
    pub(crate) signature: String,
    pub(crate) docstring: String,
    pub(crate) is_test: bool,
    pub(crate) is_public: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawAnchor {
    pub(crate) owner: RawAnchorOwner,
    pub(crate) scope: AnchorScope,
    pub(crate) text: String,
    pub(crate) line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExtractedFile {
    pub(crate) symbols: Vec<RawSymbol>,
    pub(crate) anchors: Vec<RawAnchor>,
    pub(crate) imports: Vec<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Posting {
    pub(crate) symbol_id: SymbolId,
    pub(crate) field_mask: u8,
    pub(crate) term_freq: u16,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct AnchorPosting {
    pub(crate) anchor_id: AnchorId,
    pub(crate) term_freq: u16,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum EdgeKind {
    Calls,
    References,
    Implements,
    Imports,
    TypeOf,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GraphEdge {
    pub(crate) from: SymbolId,
    pub(crate) to: SymbolId,
    pub(crate) kind: EdgeKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileIndexBatch {
    pub(crate) file: FileMeta,
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) anchors: Vec<Anchor>,
    pub(crate) symbol_postings: Vec<(String, Posting)>,
    pub(crate) trigram_postings: Vec<([u8; 3], SymbolId)>,
    pub(crate) anchor_postings: Vec<(String, AnchorPosting)>,
}
