//! Deterministic little-endian binary codec for TurboFox values.
//!
//! All decoders validate remaining buffer length, UTF-8 validity, and enum discriminants,
//! returning `SetuError::Storage` on truncated or corrupt input instead of panicking.

use crate::error::{Result, SetuError};
use crate::types::{
    Anchor, AnchorId, AnchorOwner, AnchorPosting, AnchorScope, EdgeKind, FileId, FileMeta,
    GraphEdge, Language, Posting, Symbol, SymbolId, SymbolKind,
};

fn storage_err(msg: impl Into<String>) -> SetuError {
    SetuError::Storage(msg.into())
}

fn put_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}

fn take_u8(cur: &mut &[u8]) -> Result<u8> {
    let (&b, rest) = cur
        .split_first()
        .ok_or_else(|| storage_err("truncated buffer reading u8"))?;
    *cur = rest;
    Ok(b)
}

fn put_bool(out: &mut Vec<u8>, v: bool) {
    put_u8(out, u8::from(v));
}

fn take_bool(cur: &mut &[u8]) -> Result<bool> {
    match take_u8(cur)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(storage_err(format!("invalid bool discriminant: {other}"))),
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn take_u16(cur: &mut &[u8]) -> Result<u16> {
    let (bytes, rest) = cur
        .split_at_checked(2)
        .ok_or_else(|| storage_err("truncated buffer reading u16"))?;
    *cur = rest;
    let arr: [u8; 2] = bytes
        .try_into()
        .map_err(|_| storage_err("invalid u16 slice length"))?;
    Ok(u16::from_le_bytes(arr))
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn take_u32(cur: &mut &[u8]) -> Result<u32> {
    let (bytes, rest) = cur
        .split_at_checked(4)
        .ok_or_else(|| storage_err("truncated buffer reading u32"))?;
    *cur = rest;
    let arr: [u8; 4] = bytes
        .try_into()
        .map_err(|_| storage_err("invalid u32 slice length"))?;
    Ok(u32::from_le_bytes(arr))
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn take_u64(cur: &mut &[u8]) -> Result<u64> {
    let (bytes, rest) = cur
        .split_at_checked(8)
        .ok_or_else(|| storage_err("truncated buffer reading u64"))?;
    *cur = rest;
    let arr: [u8; 8] = bytes
        .try_into()
        .map_err(|_| storage_err("invalid u64 slice length"))?;
    Ok(u64::from_le_bytes(arr))
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Result<()> {
    let len = u32::try_from(s.len())
        .map_err(|_| storage_err(format!("string length {} exceeds u32::MAX", s.len())))?;
    put_u32(out, len);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn take_str(cur: &mut &[u8]) -> Result<String> {
    let len = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("string length overflows usize"))?;
    let (bytes, rest) = cur
        .split_at_checked(len)
        .ok_or_else(|| storage_err("truncated buffer reading string"))?;
    *cur = rest;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| storage_err("invalid UTF-8 in stored string"))
}

fn ensure_eof(cur: &[u8]) -> Result<()> {
    if cur.is_empty() {
        Ok(())
    } else {
        Err(storage_err(format!(
            "trailing {} bytes in decoded value",
            cur.len()
        )))
    }
}

fn language_to_u8(lang: Language) -> u8 {
    match lang {
        Language::Rust => 0,
        Language::Python => 1,
        Language::JavaScript => 2,
        Language::TypeScript => 3,
        Language::Html => 4,
        Language::Css => 5,
        Language::Dart => 6,
        Language::Yaml => 7,
        Language::Toml => 8,
        Language::Json => 9,
        Language::Sql => 0x0a,
        Language::Markdown => 0x0b,
        Language::Go => 0x0c,
        Language::Env => 0x0d,
        Language::Shell => 0x0e,
        Language::Svelte => 0x0f,
        Language::Vue => 0x10,
        Language::Proto => 0x11,
        Language::C => 0x12,
        Language::Cpp => 0x13,
        Language::Makefile => 0x14,
        Language::Unknown => 0x15,
    }
}

fn language_from_u8(v: u8) -> Result<Language> {
    match v {
        0 => Ok(Language::Rust),
        1 => Ok(Language::Python),
        2 => Ok(Language::JavaScript),
        3 => Ok(Language::TypeScript),
        4 => Ok(Language::Html),
        5 => Ok(Language::Css),
        6 => Ok(Language::Dart),
        7 => Ok(Language::Yaml),
        8 => Ok(Language::Toml),
        9 => Ok(Language::Json),
        0x0a => Ok(Language::Sql),
        0x0b => Ok(Language::Markdown),
        0x0c => Ok(Language::Go),
        0x0d => Ok(Language::Env),
        0x0e => Ok(Language::Shell),
        0x0f => Ok(Language::Svelte),
        0x10 => Ok(Language::Vue),
        0x11 => Ok(Language::Proto),
        0x12 => Ok(Language::C),
        0x13 => Ok(Language::Cpp),
        0x14 => Ok(Language::Makefile),
        0x15 => Ok(Language::Unknown),
        other => Err(storage_err(format!(
            "unknown Language discriminant: {other}"
        ))),
    }
}

fn symbol_kind_to_u8(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Function => 0,
        SymbolKind::Method => 1,
        SymbolKind::Struct => 2,
        SymbolKind::Class => 3,
        SymbolKind::Enum => 4,
        SymbolKind::Trait => 5,
        SymbolKind::Interface => 6,
        SymbolKind::TypeAlias => 7,
        SymbolKind::Const => 8,
        SymbolKind::Static => 9,
        SymbolKind::Module => 0x0a,
        SymbolKind::Component => 0x0b,
        SymbolKind::Macro => 0x0c,
    }
}

fn symbol_kind_from_u8(v: u8) -> Result<SymbolKind> {
    match v {
        0 => Ok(SymbolKind::Function),
        1 => Ok(SymbolKind::Method),
        2 => Ok(SymbolKind::Struct),
        3 => Ok(SymbolKind::Class),
        4 => Ok(SymbolKind::Enum),
        5 => Ok(SymbolKind::Trait),
        6 => Ok(SymbolKind::Interface),
        7 => Ok(SymbolKind::TypeAlias),
        8 => Ok(SymbolKind::Const),
        9 => Ok(SymbolKind::Static),
        0x0a => Ok(SymbolKind::Module),
        0x0b => Ok(SymbolKind::Component),
        0x0c => Ok(SymbolKind::Macro),
        other => Err(storage_err(format!(
            "unknown SymbolKind discriminant: {other}"
        ))),
    }
}

fn anchor_scope_to_u8(scope: AnchorScope) -> u8 {
    match scope {
        AnchorScope::UiText => 0,
        AnchorScope::I18n => 1,
        AnchorScope::Route => 2,
        AnchorScope::ConfigEnv => 3,
        AnchorScope::ErrorMsg => 4,
        AnchorScope::Docs => 5,
    }
}

fn anchor_scope_from_u8(v: u8) -> Result<AnchorScope> {
    match v {
        0 => Ok(AnchorScope::UiText),
        1 => Ok(AnchorScope::I18n),
        2 => Ok(AnchorScope::Route),
        3 => Ok(AnchorScope::ConfigEnv),
        4 => Ok(AnchorScope::ErrorMsg),
        5 => Ok(AnchorScope::Docs),
        other => Err(storage_err(format!(
            "unknown AnchorScope discriminant: {other}"
        ))),
    }
}

fn edge_kind_to_u8(kind: EdgeKind) -> u8 {
    match kind {
        EdgeKind::Calls => 0,
        EdgeKind::References => 1,
        EdgeKind::Implements => 2,
        EdgeKind::Imports => 3,
        EdgeKind::TypeOf => 4,
    }
}

fn edge_kind_from_u8(v: u8) -> Result<EdgeKind> {
    match v {
        0 => Ok(EdgeKind::Calls),
        1 => Ok(EdgeKind::References),
        2 => Ok(EdgeKind::Implements),
        3 => Ok(EdgeKind::Imports),
        4 => Ok(EdgeKind::TypeOf),
        other => Err(storage_err(format!(
            "unknown EdgeKind discriminant: {other}"
        ))),
    }
}

/// Encodes a `FileMeta` record into little-endian bytes.
fn write_file_meta(out: &mut Vec<u8>, meta: &FileMeta) -> Result<()> {
    put_u32(out, meta.id.0);
    put_str(out, &meta.path)?;
    put_u8(out, language_to_u8(meta.language));
    put_u64(out, meta.content_hash);
    put_u64(out, meta.modified_unix_secs);
    put_u64(out, meta.size_bytes);
    Ok(())
}

fn read_file_meta(cur: &mut &[u8]) -> Result<FileMeta> {
    let id = FileId(take_u32(cur)?);
    let path = take_str(cur)?;
    let language = language_from_u8(take_u8(cur)?)?;
    let content_hash = take_u64(cur)?;
    let modified_unix_secs = take_u64(cur)?;
    let size_bytes = take_u64(cur)?;
    Ok(FileMeta {
        id,
        path,
        language,
        content_hash,
        modified_unix_secs,
        size_bytes,
    })
}

fn write_u32_vec(out: &mut Vec<u8>, values: &[u32]) -> Result<()> {
    let count =
        u32::try_from(values.len()).map_err(|_| storage_err("u32 vec length exceeds u32::MAX"))?;
    put_u32(out, count);
    for &v in values {
        put_u32(out, v);
    }
    Ok(())
}

fn read_u32_vec(cur: &mut &[u8]) -> Result<Vec<u32>> {
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("u32 vec count overflows usize"))?;
    let needed = count
        .checked_mul(4)
        .ok_or_else(|| storage_err("u32 vec byte size overflow"))?;
    if cur.len() < needed {
        return Err(storage_err("truncated buffer reading u32 vec"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(take_u32(cur)?);
    }
    Ok(out)
}

fn write_string_vec(out: &mut Vec<u8>, values: &[String]) -> Result<()> {
    let count = u32::try_from(values.len())
        .map_err(|_| storage_err("string vec length exceeds u32::MAX"))?;
    put_u32(out, count);
    for s in values {
        put_str(out, s)?;
    }
    Ok(())
}

fn read_string_vec(cur: &mut &[u8]) -> Result<Vec<String>> {
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("string vec count overflows usize"))?;
    let mut out = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        out.push(take_str(cur)?);
    }
    Ok(out)
}

fn write_trigram_vec(out: &mut Vec<u8>, values: &[[u8; 3]]) -> Result<()> {
    let count = u32::try_from(values.len())
        .map_err(|_| storage_err("trigram vec length exceeds u32::MAX"))?;
    put_u32(out, count);
    for tri in values {
        out.extend_from_slice(tri);
    }
    Ok(())
}

fn read_trigram_vec(cur: &mut &[u8]) -> Result<Vec<[u8; 3]>> {
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("trigram vec count overflows usize"))?;
    let needed = count
        .checked_mul(3)
        .ok_or_else(|| storage_err("trigram vec byte size overflow"))?;
    if cur.len() < needed {
        return Err(storage_err("truncated buffer reading trigram vec"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let (tri, rest) = cur
            .split_at_checked(3)
            .ok_or_else(|| storage_err("truncated buffer reading trigram"))?;
        *cur = rest;
        let arr: [u8; 3] = tri
            .try_into()
            .map_err(|_| storage_err("invalid trigram length"))?;
        out.push(arr);
    }
    Ok(out)
}

/// Packed per-file metadata and forward invalidation lists stored under `f:<u32_be>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRecord {
    pub(crate) meta: FileMeta,
    pub(crate) sym_ids: Vec<u32>,
    pub(crate) anc_ids: Vec<u32>,
    pub(crate) sym_tokens: Vec<String>,
    pub(crate) trigrams: Vec<[u8; 3]>,
    pub(crate) anc_tokens: Vec<String>,
}

/// Encodes a `FileRecord` with `FileMeta` first so metadata-only callers can decode the prefix.
pub(crate) fn encode_file_record(rec: &FileRecord) -> Result<Vec<u8>> {
    let cap = 53
        + rec.meta.path.len()
        + rec.sym_ids.len() * 4
        + rec.anc_ids.len() * 4
        + rec.sym_tokens.len() * 8
        + rec.trigrams.len() * 3
        + rec.anc_tokens.len() * 8;
    let mut out = Vec::with_capacity(cap);
    write_file_meta(&mut out, &rec.meta)?;
    write_u32_vec(&mut out, &rec.sym_ids)?;
    write_u32_vec(&mut out, &rec.anc_ids)?;
    write_string_vec(&mut out, &rec.sym_tokens)?;
    write_trigram_vec(&mut out, &rec.trigrams)?;
    write_string_vec(&mut out, &rec.anc_tokens)?;
    Ok(out)
}

/// Decodes a full `FileRecord` encoded by `encode_file_record`.
pub(crate) fn decode_file_record(mut bytes: &[u8]) -> Result<FileRecord> {
    let cur = &mut bytes;
    let meta = read_file_meta(cur)?;
    let sym_ids = read_u32_vec(cur)?;
    let anc_ids = read_u32_vec(cur)?;
    let sym_tokens = read_string_vec(cur)?;
    let trigrams = read_trigram_vec(cur)?;
    let anc_tokens = read_string_vec(cur)?;
    ensure_eof(cur)?;
    Ok(FileRecord {
        meta,
        sym_ids,
        anc_ids,
        sym_tokens,
        trigrams,
        anc_tokens,
    })
}

/// Decodes only the leading `FileMeta` from a packed `FileRecord` buffer.
pub(crate) fn decode_file_meta_prefix(mut bytes: &[u8]) -> Result<FileMeta> {
    read_file_meta(&mut bytes)
}

/// Decodes only `sym_ids` from a packed `FileRecord` buffer without decoding trailing token lists.
pub(crate) fn decode_file_sym_ids(mut bytes: &[u8]) -> Result<Vec<u32>> {
    let cur = &mut bytes;
    let _ = read_file_meta(cur)?;
    read_u32_vec(cur)
}

/// Encodes a `FileMeta` record into little-endian bytes.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn encode_file_meta(meta: &FileMeta) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(33 + meta.path.len());
    write_file_meta(&mut out, meta)?;
    Ok(out)
}

/// Decodes a `FileMeta` record, rejecting truncated buffers or unknown discriminants.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_file_meta(mut bytes: &[u8]) -> Result<FileMeta> {
    let cur = &mut bytes;
    let meta = read_file_meta(cur)?;
    ensure_eof(cur)?;
    Ok(meta)
}

fn write_symbol(out: &mut Vec<u8>, sym: &Symbol) -> Result<()> {
    put_u32(out, sym.id.0);
    put_u32(out, sym.file_id.0);
    put_str(out, &sym.name)?;
    put_str(out, &sym.qualified_name)?;
    put_u8(out, symbol_kind_to_u8(sym.kind));
    put_u32(out, sym.start_line);
    put_u32(out, sym.end_line);
    put_u32(out, sym.start_byte);
    put_u32(out, sym.end_byte);
    put_str(out, &sym.signature)?;
    put_str(out, &sym.docstring)?;
    put_bool(out, sym.is_test);
    put_bool(out, sym.is_public);
    Ok(())
}

fn read_symbol(cur: &mut &[u8]) -> Result<Symbol> {
    let id = SymbolId(take_u32(cur)?);
    let file_id = FileId(take_u32(cur)?);
    let name = take_str(cur)?;
    let qualified_name = take_str(cur)?;
    let kind = symbol_kind_from_u8(take_u8(cur)?)?;
    let start_line = take_u32(cur)?;
    let end_line = take_u32(cur)?;
    let start_byte = take_u32(cur)?;
    let end_byte = take_u32(cur)?;
    let signature = take_str(cur)?;
    let docstring = take_str(cur)?;
    let is_test = take_bool(cur)?;
    let is_public = take_bool(cur)?;
    Ok(Symbol {
        id,
        file_id,
        name,
        qualified_name,
        kind,
        start_line,
        end_line,
        start_byte,
        end_byte,
        signature,
        docstring,
        is_test,
        is_public,
    })
}

/// Encodes a `Symbol` record into little-endian bytes.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn encode_symbol(sym: &Symbol) -> Result<Vec<u8>> {
    let cap =
        43 + sym.name.len() + sym.qualified_name.len() + sym.signature.len() + sym.docstring.len();
    let mut out = Vec::with_capacity(cap);
    write_symbol(&mut out, sym)?;
    Ok(out)
}

/// Decodes a `Symbol` record.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_symbol(mut bytes: &[u8]) -> Result<Symbol> {
    let cur = &mut bytes;
    let sym = read_symbol(cur)?;
    ensure_eof(cur)?;
    Ok(sym)
}

/// Encodes a bucket of `Symbol` records stored under `sb:<bucket_id>`.
pub(crate) fn encode_symbol_bucket(symbols: &[Symbol]) -> Result<Vec<u8>> {
    let count = u32::try_from(symbols.len())
        .map_err(|_| storage_err("symbol bucket length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + symbols.len() * 128);
    put_u32(&mut out, count);
    for sym in symbols {
        write_symbol(&mut out, sym)?;
    }
    Ok(out)
}

/// Decodes a bucket of `Symbol` records encoded by `encode_symbol_bucket`.
pub(crate) fn decode_symbol_bucket(mut bytes: &[u8]) -> Result<Vec<Symbol>> {
    let cur = &mut bytes;
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("symbol bucket count overflows usize"))?;
    let mut out = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        out.push(read_symbol(cur)?);
    }
    ensure_eof(cur)?;
    Ok(out)
}

fn write_anchor(out: &mut Vec<u8>, anchor: &Anchor) -> Result<()> {
    put_u32(out, anchor.id.0);
    put_u32(out, anchor.file_id.0);
    match &anchor.owner {
        AnchorOwner::Symbol(sym_id) => {
            put_u8(out, 0);
            put_u32(out, sym_id.0);
        }
        AnchorOwner::Structural(tag) => {
            put_u8(out, 1);
            put_str(out, tag)?;
        }
    }
    put_u8(out, anchor_scope_to_u8(anchor.scope));
    put_str(out, &anchor.text)?;
    put_u32(out, anchor.line);
    Ok(())
}

fn read_anchor(cur: &mut &[u8]) -> Result<Anchor> {
    let id = AnchorId(take_u32(cur)?);
    let file_id = FileId(take_u32(cur)?);
    let owner = match take_u8(cur)? {
        0 => AnchorOwner::Symbol(SymbolId(take_u32(cur)?)),
        1 => AnchorOwner::Structural(take_str(cur)?),
        other => {
            return Err(storage_err(format!(
                "unknown AnchorOwner discriminant: {other}"
            )));
        }
    };
    let scope = anchor_scope_from_u8(take_u8(cur)?)?;
    let text = take_str(cur)?;
    let line = take_u32(cur)?;
    Ok(Anchor {
        id,
        file_id,
        owner,
        scope,
        text,
        line,
    })
}

/// Encodes an `Anchor` record into little-endian bytes.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn encode_anchor(anchor: &Anchor) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(24 + anchor.text.len());
    write_anchor(&mut out, anchor)?;
    Ok(out)
}

/// Decodes an `Anchor` record.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_anchor(mut bytes: &[u8]) -> Result<Anchor> {
    let cur = &mut bytes;
    let anchor = read_anchor(cur)?;
    ensure_eof(cur)?;
    Ok(anchor)
}

/// Encodes a bucket of `Anchor` records stored under `ab:<bucket_id>`.
pub(crate) fn encode_anchor_bucket(anchors: &[Anchor]) -> Result<Vec<u8>> {
    let count = u32::try_from(anchors.len())
        .map_err(|_| storage_err("anchor bucket length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + anchors.len() * 64);
    put_u32(&mut out, count);
    for anc in anchors {
        write_anchor(&mut out, anc)?;
    }
    Ok(out)
}

/// Decodes a bucket of `Anchor` records encoded by `encode_anchor_bucket`.
pub(crate) fn decode_anchor_bucket(mut bytes: &[u8]) -> Result<Vec<Anchor>> {
    let cur = &mut bytes;
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("anchor bucket count overflows usize"))?;
    let mut out = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        out.push(read_anchor(cur)?);
    }
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes a slice of `u32` IDs with a `u32` length prefix.
pub(crate) fn encode_u32_vec(values: &[u32]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(4 + values.len() * 4);
    write_u32_vec(&mut out, values)?;
    Ok(out)
}

/// Decodes a `Vec<u32>` encoded by `encode_u32_vec`.
pub(crate) fn decode_u32_vec(mut bytes: &[u8]) -> Result<Vec<u32>> {
    let cur = &mut bytes;
    let out = read_u32_vec(cur)?;
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes a slice of strings with a `u32` count prefix.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn encode_string_vec(values: &[String]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(4 + values.len() * 8);
    write_string_vec(&mut out, values)?;
    Ok(out)
}

/// Decodes a `Vec<String>` encoded by `encode_string_vec`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_string_vec(mut bytes: &[u8]) -> Result<Vec<String>> {
    let cur = &mut bytes;
    let out = read_string_vec(cur)?;
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes a slice of 3-byte trigrams with a `u32` count prefix.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn encode_trigram_vec(values: &[[u8; 3]]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(4 + values.len() * 3);
    write_trigram_vec(&mut out, values)?;
    Ok(out)
}

/// Decodes a `Vec<[u8; 3]>` encoded by `encode_trigram_vec`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn decode_trigram_vec(mut bytes: &[u8]) -> Result<Vec<[u8; 3]>> {
    let cur = &mut bytes;
    let out = read_trigram_vec(cur)?;
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes a collision bucket mapping file paths to `FileId`.
pub(crate) fn encode_path_bucket(entries: &[(String, FileId)]) -> Result<Vec<u8>> {
    let count = u32::try_from(entries.len())
        .map_err(|_| storage_err("path bucket length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + entries.len() * 16);
    put_u32(&mut out, count);
    for (path, file_id) in entries {
        put_str(&mut out, path)?;
        put_u32(&mut out, file_id.0);
    }
    Ok(out)
}

/// Decodes a path collision bucket encoded by `encode_path_bucket`.
pub(crate) fn decode_path_bucket(mut bytes: &[u8]) -> Result<Vec<(String, FileId)>> {
    let cur = &mut bytes;
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("path bucket count overflows usize"))?;
    let mut out = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let path = take_str(cur)?;
        let file_id = FileId(take_u32(cur)?);
        out.push((path, file_id));
    }
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes symbol postings at 7 packed bytes per entry (`u32` id + `u8` mask + `u16` tf).
pub(crate) fn encode_postings(postings: &[Posting]) -> Result<Vec<u8>> {
    let count = u32::try_from(postings.len())
        .map_err(|_| storage_err("posting vec length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + postings.len() * 7);
    put_u32(&mut out, count);
    for p in postings {
        put_u32(&mut out, p.symbol_id.0);
        put_u8(&mut out, p.field_mask);
        put_u16(&mut out, p.term_freq);
    }
    Ok(out)
}

/// Decodes symbol postings encoded by `encode_postings`.
pub(crate) fn decode_postings(mut bytes: &[u8]) -> Result<Vec<Posting>> {
    let cur = &mut bytes;
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("posting count overflows usize"))?;
    let needed = count
        .checked_mul(7)
        .ok_or_else(|| storage_err("posting byte size overflow"))?;
    if cur.len() < needed {
        return Err(storage_err("truncated buffer reading postings"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let symbol_id = SymbolId(take_u32(cur)?);
        let field_mask = take_u8(cur)?;
        let term_freq = take_u16(cur)?;
        out.push(Posting {
            symbol_id,
            field_mask,
            term_freq,
        });
    }
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes anchor postings at 6 packed bytes per entry (`u32` id + `u16` tf).
pub(crate) fn encode_anchor_postings(postings: &[AnchorPosting]) -> Result<Vec<u8>> {
    let count = u32::try_from(postings.len())
        .map_err(|_| storage_err("anchor posting vec length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + postings.len() * 6);
    put_u32(&mut out, count);
    for p in postings {
        put_u32(&mut out, p.anchor_id.0);
        put_u16(&mut out, p.term_freq);
    }
    Ok(out)
}

/// Decodes anchor postings encoded by `encode_anchor_postings`.
pub(crate) fn decode_anchor_postings(mut bytes: &[u8]) -> Result<Vec<AnchorPosting>> {
    let cur = &mut bytes;
    let count = usize::try_from(take_u32(cur)?)
        .map_err(|_| storage_err("anchor posting count overflows usize"))?;
    let needed = count
        .checked_mul(6)
        .ok_or_else(|| storage_err("anchor posting byte size overflow"))?;
    if cur.len() < needed {
        return Err(storage_err("truncated buffer reading anchor postings"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let anchor_id = AnchorId(take_u32(cur)?);
        let term_freq = take_u16(cur)?;
        out.push(AnchorPosting {
            anchor_id,
            term_freq,
        });
    }
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes graph edges at 9 packed bytes per entry (`u32` from + `u32` to + `u8` kind).
pub(crate) fn encode_edges(edges: &[GraphEdge]) -> Result<Vec<u8>> {
    let count =
        u32::try_from(edges.len()).map_err(|_| storage_err("edge vec length exceeds u32::MAX"))?;
    let mut out = Vec::with_capacity(4 + edges.len() * 9);
    put_u32(&mut out, count);
    for e in edges {
        put_u32(&mut out, e.from.0);
        put_u32(&mut out, e.to.0);
        put_u8(&mut out, edge_kind_to_u8(e.kind));
    }
    Ok(out)
}

/// Decodes graph edges encoded by `encode_edges`.
pub(crate) fn decode_edges(mut bytes: &[u8]) -> Result<Vec<GraphEdge>> {
    let cur = &mut bytes;
    let count =
        usize::try_from(take_u32(cur)?).map_err(|_| storage_err("edge count overflows usize"))?;
    let needed = count
        .checked_mul(9)
        .ok_or_else(|| storage_err("edge byte size overflow"))?;
    if cur.len() < needed {
        return Err(storage_err("truncated buffer reading edges"));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let from = SymbolId(take_u32(cur)?);
        let to = SymbolId(take_u32(cur)?);
        let kind = edge_kind_from_u8(take_u8(cur)?)?;
        out.push(GraphEdge { from, to, kind });
    }
    ensure_eof(cur)?;
    Ok(out)
}

/// Encodes file centrality scores at 8 packed bytes per entry (`u32` LE id + `f32` LE score).
pub(crate) fn encode_centrality(scores: &[(FileId, f32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(scores.len() * 8);
    for &(file_id, score) in scores {
        put_u32(&mut out, file_id.0);
        out.extend_from_slice(&score.to_le_bytes());
    }
    out
}

/// Decodes packed file centrality scores encoded by `encode_centrality`.
pub(crate) fn decode_centrality(mut bytes: &[u8]) -> Result<Vec<(FileId, f32)>> {
    if !bytes.len().is_multiple_of(8) {
        return Err(storage_err(format!(
            "truncated centrality buffer: {} bytes is not a multiple of 8",
            bytes.len()
        )));
    }
    let count = bytes.len() / 8;
    let cur = &mut bytes;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let file_id = FileId(take_u32(cur)?);
        let (score_bytes, rest) = cur
            .split_at_checked(4)
            .ok_or_else(|| storage_err("truncated buffer reading centrality score"))?;
        *cur = rest;
        let arr: [u8; 4] = score_bytes
            .try_into()
            .map_err(|_| storage_err("invalid f32 slice length"))?;
        out.push((file_id, f32::from_le_bytes(arr)));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_file_record_and_prefix_decoders() {
        let rec = FileRecord {
            meta: FileMeta {
                id: FileId(9),
                path: "src/lib.rs".to_string(),
                language: Language::Rust,
                content_hash: 0x1234_5678,
                modified_unix_secs: 1_700_000_000,
                size_bytes: 512,
            },
            sym_ids: vec![1, 2, 3],
            anc_ids: vec![10],
            sym_tokens: vec!["alpha".to_string(), "beta".to_string()],
            trigrams: vec![*b"alp", *b"bet"],
            anc_tokens: vec!["heading".to_string()],
        };
        let encoded = encode_file_record(&rec).unwrap();
        assert_eq!(decode_file_record(&encoded).unwrap(), rec);
        assert_eq!(decode_file_meta_prefix(&encoded).unwrap(), rec.meta);
        assert_eq!(decode_file_sym_ids(&encoded).unwrap(), rec.sym_ids);
    }

    #[test]
    fn roundtrip_file_meta_and_unicode() {
        let meta = FileMeta {
            id: FileId(7),
            path: "src/héllo_🦀.rs".to_string(),
            language: Language::Rust,
            content_hash: 0xdead_beef_cafe_babe,
            modified_unix_secs: 1_700_000_123,
            size_bytes: 4096,
        };
        let encoded = encode_file_meta(&meta).unwrap();
        let decoded = decode_file_meta(&encoded).unwrap();
        assert_eq!(decoded, meta);
    }

    #[test]
    fn roundtrip_symbol_and_anchor_variants() {
        let sym = Symbol {
            id: SymbolId(42),
            file_id: FileId(7),
            name: "parse".to_string(),
            qualified_name: "mod::parse".to_string(),
            kind: SymbolKind::Function,
            start_line: 10,
            end_line: 25,
            start_byte: 100,
            end_byte: 500,
            signature: "fn parse(input: &str)".to_string(),
            docstring: "Parses UTF-8 input ✨".to_string(),
            is_test: false,
            is_public: true,
        };
        assert_eq!(decode_symbol(&encode_symbol(&sym).unwrap()).unwrap(), sym);

        let anc_sym = Anchor {
            id: AnchorId(1),
            file_id: FileId(7),
            owner: AnchorOwner::Symbol(SymbolId(42)),
            scope: AnchorScope::ErrorMsg,
            text: "failed to parse".to_string(),
            line: 12,
        };
        assert_eq!(
            decode_anchor(&encode_anchor(&anc_sym).unwrap()).unwrap(),
            anc_sym
        );

        let anc_struct = Anchor {
            id: AnchorId(2),
            file_id: FileId(7),
            owner: AnchorOwner::Structural("header".to_string()),
            scope: AnchorScope::UiText,
            text: "Welcome".to_string(),
            line: 0,
        };
        assert_eq!(
            decode_anchor(&encode_anchor(&anc_struct).unwrap()).unwrap(),
            anc_struct
        );
    }

    #[test]
    fn roundtrip_vecs_postings_and_edges() {
        let ids = vec![1, 2, 0xffff_ffff];
        assert_eq!(decode_u32_vec(&encode_u32_vec(&ids).unwrap()).unwrap(), ids);
        assert!(
            decode_u32_vec(&encode_u32_vec(&[]).unwrap())
                .unwrap()
                .is_empty()
        );

        let strs = vec!["alpha".to_string(), "β".to_string()];
        assert_eq!(
            decode_string_vec(&encode_string_vec(&strs).unwrap()).unwrap(),
            strs
        );

        let tris = vec![*b"par", *b"ars"];
        assert_eq!(
            decode_trigram_vec(&encode_trigram_vec(&tris).unwrap()).unwrap(),
            tris
        );

        let bucket = vec![("src/a.rs".to_string(), FileId(1))];
        assert_eq!(
            decode_path_bucket(&encode_path_bucket(&bucket).unwrap()).unwrap(),
            bucket
        );

        let postings = vec![Posting {
            symbol_id: SymbolId(5),
            field_mask: 0x03,
            term_freq: 12,
        }];
        let p_bytes = encode_postings(&postings).unwrap();
        assert_eq!(p_bytes.len(), 4 + 7);
        assert_eq!(decode_postings(&p_bytes).unwrap(), postings);

        let anc_postings = vec![AnchorPosting {
            anchor_id: AnchorId(9),
            term_freq: 2,
        }];
        let ap_bytes = encode_anchor_postings(&anc_postings).unwrap();
        assert_eq!(ap_bytes.len(), 4 + 6);
        assert_eq!(decode_anchor_postings(&ap_bytes).unwrap(), anc_postings);

        let edges = vec![GraphEdge {
            from: SymbolId(1),
            to: SymbolId(2),
            kind: EdgeKind::Calls,
        }];
        let e_bytes = encode_edges(&edges).unwrap();
        assert_eq!(e_bytes.len(), 4 + 9);
        assert_eq!(decode_edges(&e_bytes).unwrap(), edges);
    }

    #[test]
    fn rejects_truncated_corrupt_utf8_and_unknown_discriminants() {
        assert!(decode_file_meta(&[]).is_err());
        assert!(decode_symbol(&[0, 1, 2]).is_err());
        assert!(decode_postings(&[1, 0, 0, 0, 0]).is_err());
        assert!(decode_edges(&[1, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());

        // Invalid UTF-8 in FileMeta.path
        let mut bad_utf8 = Vec::new();
        put_u32(&mut bad_utf8, 1);
        put_u32(&mut bad_utf8, 2);
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        put_u8(&mut bad_utf8, 0);
        put_u64(&mut bad_utf8, 0);
        put_u64(&mut bad_utf8, 0);
        put_u64(&mut bad_utf8, 0);
        assert!(decode_file_meta(&bad_utf8).is_err());

        // Unknown Language discriminant
        let mut bad_lang = encode_file_meta(&FileMeta {
            id: FileId(0),
            path: "a".to_string(),
            language: Language::Rust,
            content_hash: 0,
            modified_unix_secs: 0,
            size_bytes: 0,
        })
        .unwrap();
        bad_lang[9] = 0xfe;
        assert!(decode_file_meta(&bad_lang).is_err());

        // Unknown EdgeKind discriminant
        let mut bad_edge = encode_edges(&[GraphEdge {
            from: SymbolId(0),
            to: SymbolId(1),
            kind: EdgeKind::Calls,
        }])
        .unwrap();
        *bad_edge.last_mut().unwrap() = 0xaa;
        assert!(decode_edges(&bad_edge).is_err());
    }

    #[test]
    fn roundtrip_all_language_variants() {
        let variants = [
            Language::Rust,
            Language::Python,
            Language::JavaScript,
            Language::TypeScript,
            Language::Html,
            Language::Css,
            Language::Dart,
            Language::Yaml,
            Language::Toml,
            Language::Json,
            Language::Sql,
            Language::Markdown,
            Language::Go,
            Language::Env,
            Language::Shell,
            Language::Svelte,
            Language::Vue,
            Language::Proto,
            Language::C,
            Language::Cpp,
            Language::Makefile,
            Language::Unknown,
        ];
        for (idx, &lang) in variants.iter().enumerate() {
            assert_eq!(language_to_u8(lang), idx as u8);
            assert_eq!(language_from_u8(idx as u8).unwrap(), lang);
        }
    }

    #[test]
    fn roundtrip_centrality_and_rejects_truncated() {
        let scores = vec![(FileId(1), 0.75_f32), (FileId(42), 0.125_f32)];
        let bytes = encode_centrality(&scores);
        assert_eq!(bytes.len(), 16);
        assert_eq!(decode_centrality(&bytes).unwrap(), scores);
        assert!(decode_centrality(&[]).unwrap().is_empty());
        assert!(matches!(
            decode_centrality(&[1, 2, 3, 4, 5]),
            Err(SetuError::Storage(_))
        ));
    }
}
