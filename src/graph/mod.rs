//! Lazy LSP-backed call/reference graph resolution, AST mapping, and persistent caching.
//!
//! Queries language servers only on cache misses for the requested direction(s), maps returned
//! LSP locations back to their narrowest enclosing AST `Symbol`, persists edges into
//! `StorageEngine`, and serves bounded depth-1 / depth-2 traversals strictly from cached edges.
//! Session-level `resolved_incoming` / `resolved_outgoing` sets prevent repeatedly querying LSP
//! for symbols with zero callers or callees.

pub(crate) mod resolve;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::error::{Result, SetuError};
use crate::graph::resolve::{
    SymbolTarget, find_enclosing_symbol, find_symbol_lsp_position, resolve_target_symbol,
    uri_to_repo_rel_path,
};
use crate::lsp::client::{
    LspCallHierarchyItem, LspCapabilities, LspIncomingCall, LspLocation, LspOutgoingCall,
};
use crate::lsp::coords::LspPosition;
use crate::lsp::pool::LspPool;
use crate::traits::StorageEngine;
use crate::types::{EdgeKind, FileId, FileMeta, GraphEdge, Language, Symbol, SymbolId, SymbolKind};

const DEFAULT_DEPTH: u8 = 1;
const DEFAULT_MAX_EDGES: usize = 20;
const MAX_ALLOWED_EDGES: usize = 50;

/// Minimal LSP query surface used by `GraphEngine` so resolution stays mock-testable.
pub(crate) trait LspQueryClient {
    fn capabilities(&mut self, lang: Language, file_path: &Path) -> Result<LspCapabilities>;
    fn references(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
        include_declaration: bool,
    ) -> Result<Vec<LspLocation>>;
    fn prepare_call_hierarchy(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
    ) -> Result<Vec<LspCallHierarchyItem>>;
    fn incoming_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspIncomingCall>>;
    fn outgoing_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspOutgoingCall>>;
    fn is_indexing(&self, _lang: Language, _file_path: &Path) -> bool {
        false
    }
    fn wait_until_ready(&mut self, _lang: Language, _file_path: &Path) -> bool {
        true
    }
}

impl LspQueryClient for LspPool {
    fn capabilities(&mut self, lang: Language, file_path: &Path) -> Result<LspCapabilities> {
        LspPool::capabilities(self, lang, file_path)
    }

    fn references(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
        include_declaration: bool,
    ) -> Result<Vec<LspLocation>> {
        LspPool::references(self, lang, file_path, pos, include_declaration)
    }

    fn prepare_call_hierarchy(
        &mut self,
        lang: Language,
        file_path: &Path,
        pos: LspPosition,
    ) -> Result<Vec<LspCallHierarchyItem>> {
        LspPool::prepare_call_hierarchy(self, lang, file_path, pos)
    }

    fn incoming_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspIncomingCall>> {
        LspPool::incoming_calls(self, lang, file_path, item)
    }

    fn outgoing_calls(
        &mut self,
        lang: Language,
        file_path: &Path,
        item: &LspCallHierarchyItem,
    ) -> Result<Vec<LspOutgoingCall>> {
        LspPool::outgoing_calls(self, lang, file_path, item)
    }

    fn is_indexing(&self, lang: Language, file_path: &Path) -> bool {
        LspPool::is_indexing(self, lang, file_path)
    }

    fn wait_until_ready(&mut self, lang: Language, file_path: &Path) -> bool {
        LspPool::wait_until_ready(self, lang, file_path)
    }
}

/// Edge traversal direction for `GraphEngine::inspect_symbol`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum GraphDirection {
    #[default]
    Both,
    Incoming,
    Outgoing,
}

/// Parameters controlling target lookup, traversal bounds, and cache bypass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InspectRequest<'a> {
    pub(crate) target: SymbolTarget<'a>,
    pub(crate) direction: GraphDirection,
    pub(crate) depth: u8,
    pub(crate) max_edges: usize,
    pub(crate) force_refresh: bool,
}

impl<'a> InspectRequest<'a> {
    /// Builds a request with default bounds (`Both`, `depth = 1`, `max_edges = 20`, cached).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(target: SymbolTarget<'a>) -> Self {
        Self {
            target,
            direction: GraphDirection::Both,
            depth: DEFAULT_DEPTH,
            max_edges: DEFAULT_MAX_EDGES,
            force_refresh: false,
        }
    }
}

/// Hydrated neighbor symbol returned by `GraphEngine::inspect_symbol`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GraphNeighbor {
    pub(crate) symbol_id: SymbolId,
    pub(crate) name: String,
    pub(crate) qualified_name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) file_path: String,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) edge_kind: EdgeKind,
    pub(crate) depth: u8,
    pub(crate) call_lines: Vec<u32>,
}

/// Result of inspecting a symbol's incoming and/or outgoing graph neighborhood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InspectResult {
    pub(crate) target: Symbol,
    pub(crate) target_file_path: String,
    pub(crate) incoming: Vec<GraphNeighbor>,
    pub(crate) outgoing: Vec<GraphNeighbor>,
    pub(crate) total_incoming: usize,
    pub(crate) total_outgoing: usize,
    pub(crate) from_cache: bool,
    pub(crate) lsp_note: Option<String>,
}

/// Stateful graph resolver caching empty LSP query outcomes and call-site lines for the session.
pub(crate) struct GraphEngine {
    repo_root: PathBuf,
    resolved_incoming: HashSet<SymbolId>,
    resolved_outgoing: HashSet<SymbolId>,
    call_sites: HashMap<(SymbolId, SymbolId), Vec<u32>>,
}

impl GraphEngine {
    /// Creates a new graph engine rooted at `repo_root`.
    pub(crate) fn new(repo_root: PathBuf) -> Self {
        Self {
            repo_root,
            resolved_incoming: HashSet::new(),
            resolved_outgoing: HashSet::new(),
            call_sites: HashMap::new(),
        }
    }

    /// Evicts `symbol_ids` from session-level empty-result caches and call-site lines.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn invalidate_symbols(&mut self, symbol_ids: &[SymbolId]) {
        for id in symbol_ids {
            self.resolved_incoming.remove(id);
            self.resolved_outgoing.remove(id);
        }
        self.call_sites
            .retain(|(from, to), _| !symbol_ids.contains(from) && !symbol_ids.contains(to));
    }

    /// Clears all session-level resolution flags and cached call-site lines.
    pub(crate) fn clear_session_cache(&mut self) {
        self.resolved_incoming.clear();
        self.resolved_outgoing.clear();
        self.call_sites.clear();
    }

    /// Resolves `req.target` and returns its bounded incoming and/or outgoing neighborhood.
    ///
    /// Queries `lsp` only for requested directions missing from both session cache and persisted
    /// `StorageEngine` edges (or when `req.force_refresh` is `true`). Depth-2 expansion strictly
    /// reads already-persisted edges and never triggers additional LSP calls.
    pub(crate) fn inspect_symbol<S: StorageEngine, L: LspQueryClient>(
        &mut self,
        store: &mut S,
        lsp: &mut L,
        req: &InspectRequest<'_>,
    ) -> Result<InspectResult> {
        let (target, target_file) = resolve_target_symbol(store, &req.target)?;
        let depth = req.depth.clamp(1, 2);
        let max_edges = req.max_edges.clamp(1, MAX_ALLOWED_EDGES);

        let want_in = matches!(
            req.direction,
            GraphDirection::Both | GraphDirection::Incoming
        );
        let want_out = matches!(
            req.direction,
            GraphDirection::Both | GraphDirection::Outgoing
        );

        let need_in = want_in
            && (req.force_refresh
                || (!self.resolved_incoming.contains(&target.id)
                    && store.get_incoming_edges(target.id)?.is_empty()));
        let need_out = want_out
            && (req.force_refresh
                || (!self.resolved_outgoing.contains(&target.id)
                    && store.get_outgoing_edges(target.id)?.is_empty()));

        let from_cache = !(need_in || need_out);
        let mut lsp_note: Option<String> = None;

        if need_in || need_out {
            let abs_target_path = self.repo_root.join(&target_file.path);
            let source = std::fs::read_to_string(&abs_target_path).map_err(|err| {
                SetuError::Lsp(format!(
                    "failed to read target file '{}': {err}",
                    abs_target_path.display()
                ))
            })?;
            let pos = find_symbol_lsp_position(&source, &target).ok_or_else(|| {
                SetuError::Lsp(format!(
                    "could not locate identifier position for '{}' in '{}'",
                    target.name, target_file.path
                ))
            })?;

            let caps = lsp.capabilities(target_file.language, &abs_target_path)?;
            let mut file_sym_cache: HashMap<String, Option<Vec<Symbol>>> = HashMap::new();
            let mut retried_after_index = false;

            loop {
                let call_item = if caps.call_hierarchy {
                    lsp.prepare_call_hierarchy(target_file.language, &abs_target_path, pos)?
                        .into_iter()
                        .next()
                } else {
                    None
                };

                let mut found_in = 0usize;
                let mut found_out = 0usize;
                let mut discovered_in: HashMap<SymbolId, EdgeKind> = HashMap::new();
                let mut discovered_out: HashMap<SymbolId, EdgeKind> = HashMap::new();
                let mut queried_calls = false;

                if need_in {
                    self.call_sites.retain(|(_, to), _| *to != target.id);

                    if caps.call_hierarchy
                        && let Some(ref item) = call_item
                    {
                        let calls =
                            lsp.incoming_calls(target_file.language, &abs_target_path, item)?;
                        for call in calls {
                            if let Some(caller_id) = map_location_to_symbol_id(
                                &self.repo_root,
                                store,
                                &mut file_sym_cache,
                                &call.from.uri,
                                call.from.selection_range.start.line,
                            )? && caller_id != target.id
                            {
                                insert_preferred_edge(
                                    &mut discovered_in,
                                    caller_id,
                                    EdgeKind::Calls,
                                );
                                for range in &call.from_ranges {
                                    record_call_line(
                                        &mut self.call_sites,
                                        caller_id,
                                        target.id,
                                        range.start.line,
                                    );
                                }
                            }
                        }
                    }

                    if caps.references {
                        let refs =
                            lsp.references(target_file.language, &abs_target_path, pos, false)?;
                        for loc in refs {
                            if let Some(referrer_id) = map_location_to_symbol_id(
                                &self.repo_root,
                                store,
                                &mut file_sym_cache,
                                &loc.uri,
                                loc.range.start.line,
                            )? && referrer_id != target.id
                            {
                                insert_preferred_edge(
                                    &mut discovered_in,
                                    referrer_id,
                                    EdgeKind::References,
                                );
                                record_call_line(
                                    &mut self.call_sites,
                                    referrer_id,
                                    target.id,
                                    loc.range.start.line,
                                );
                            }
                        }
                    }
                    found_in = discovered_in.len();
                }

                if need_out {
                    if caps.call_hierarchy {
                        if let Some(ref item) = call_item {
                            queried_calls = true;
                            self.call_sites.retain(|(from, _), _| *from != target.id);
                            let calls =
                                lsp.outgoing_calls(target_file.language, &abs_target_path, item)?;
                            for call in calls {
                                if let Some(callee_id) = map_location_to_symbol_id(
                                    &self.repo_root,
                                    store,
                                    &mut file_sym_cache,
                                    &call.to.uri,
                                    call.to.selection_range.start.line,
                                )? && callee_id != target.id
                                {
                                    insert_preferred_edge(
                                        &mut discovered_out,
                                        callee_id,
                                        EdgeKind::Calls,
                                    );
                                    for range in &call.from_ranges {
                                        record_call_line(
                                            &mut self.call_sites,
                                            target.id,
                                            callee_id,
                                            range.start.line,
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        lsp_note = Some(
                            "language server does not support callHierarchy; outgoing calls unavailable"
                                .to_string(),
                        );
                    }
                    found_out = discovered_out.len();
                }

                let indexing = lsp.is_indexing(target_file.language, &abs_target_path);
                if indexing && found_in == 0 && found_out == 0 && !retried_after_index {
                    retried_after_index = true;
                    let ready = lsp.wait_until_ready(target_file.language, &abs_target_path);
                    if ready {
                        continue;
                    }
                }

                let still_indexing = indexing
                    && lsp.is_indexing(target_file.language, &abs_target_path)
                    && found_in == 0
                    && found_out == 0;

                if need_in {
                    for (caller_id, kind) in discovered_in {
                        let mut existing = store.get_outgoing_edges(caller_id)?;
                        upsert_edge(&mut existing, caller_id, target.id, kind);
                        store.put_edges(caller_id, &existing)?;
                    }
                    if !still_indexing {
                        self.resolved_incoming.insert(target.id);
                    }
                }

                if need_out {
                    if queried_calls {
                        let mut merged: Vec<GraphEdge> = store
                            .get_outgoing_edges(target.id)?
                            .into_iter()
                            .filter(|e| e.kind != EdgeKind::Calls)
                            .collect();
                        for (callee_id, kind) in discovered_out {
                            upsert_edge(&mut merged, target.id, callee_id, kind);
                        }
                        store.put_edges(target.id, &merged)?;
                    }
                    if !still_indexing {
                        self.resolved_outgoing.insert(target.id);
                    }
                }

                if still_indexing && lsp_note.is_none() {
                    lsp_note =
                        Some("language server still indexing; empty result not cached".to_string());
                }

                break;
            }

            store.flush()?;
        }

        let mut file_cache: HashMap<FileId, Option<FileMeta>> = HashMap::new();
        let mut sym_cache: HashMap<SymbolId, Option<Symbol>> = HashMap::new();

        let (incoming, total_incoming) = if want_in {
            collect_neighbors(
                store,
                &self.call_sites,
                &mut file_cache,
                &mut sym_cache,
                target.id,
                true,
                depth,
                max_edges,
            )?
        } else {
            (Vec::new(), 0)
        };

        let (outgoing, total_outgoing) = if want_out {
            collect_neighbors(
                store,
                &self.call_sites,
                &mut file_cache,
                &mut sym_cache,
                target.id,
                false,
                depth,
                max_edges,
            )?
        } else {
            (Vec::new(), 0)
        };

        Ok(InspectResult {
            target,
            target_file_path: target_file.path,
            incoming,
            outgoing,
            total_incoming,
            total_outgoing,
            from_cache,
            lsp_note,
        })
    }
}

fn edge_kind_rank(kind: EdgeKind) -> u8 {
    match kind {
        EdgeKind::Calls => 0,
        EdgeKind::References => 1,
        EdgeKind::Implements => 2,
        EdgeKind::Imports => 3,
        EdgeKind::TypeOf => 4,
    }
}

fn insert_preferred_edge(map: &mut HashMap<SymbolId, EdgeKind>, peer: SymbolId, kind: EdgeKind) {
    match map.get_mut(&peer) {
        Some(existing) if edge_kind_rank(kind) < edge_kind_rank(*existing) => {
            *existing = kind;
        }
        Some(_) => {}
        None => {
            map.insert(peer, kind);
        }
    }
}

fn record_call_line(
    call_sites: &mut HashMap<(SymbolId, SymbolId), Vec<u32>>,
    from: SymbolId,
    to: SymbolId,
    line: u32,
) {
    let lines = call_sites.entry((from, to)).or_default();
    if let Err(idx) = lines.binary_search(&line) {
        lines.insert(idx, line);
    }
}

fn upsert_edge(edges: &mut Vec<GraphEdge>, from: SymbolId, to: SymbolId, kind: EdgeKind) {
    if let Some(existing) = edges.iter_mut().find(|e| e.from == from && e.to == to) {
        if edge_kind_rank(kind) < edge_kind_rank(existing.kind) {
            existing.kind = kind;
        }
    } else {
        edges.push(GraphEdge { from, to, kind });
    }
}

fn map_location_to_symbol_id<S: StorageEngine>(
    repo_root: &Path,
    store: &S,
    cache: &mut HashMap<String, Option<Vec<Symbol>>>,
    uri: &str,
    line: u32,
) -> Result<Option<SymbolId>> {
    let Some(rel_path) = uri_to_repo_rel_path(repo_root, uri) else {
        return Ok(None);
    };

    if !cache.contains_key(&rel_path) {
        let entry = match store.get_file_by_path(&rel_path)? {
            Some(file) => Some(store.get_file_symbols(file.id)?),
            None => None,
        };
        cache.insert(rel_path.clone(), entry);
    }

    let Some(Some(symbols)) = cache.get(&rel_path) else {
        return Ok(None);
    };
    Ok(find_enclosing_symbol(symbols, line).map(|sym| sym.id))
}

#[allow(clippy::too_many_arguments)]
fn hydrate_symbol<S: StorageEngine>(
    store: &S,
    call_sites: &HashMap<(SymbolId, SymbolId), Vec<u32>>,
    file_cache: &mut HashMap<FileId, Option<FileMeta>>,
    sym_cache: &mut HashMap<SymbolId, Option<Symbol>>,
    id: SymbolId,
    edge_key: (SymbolId, SymbolId),
    edge_kind: EdgeKind,
    depth: u8,
) -> Result<Option<GraphNeighbor>> {
    if let std::collections::hash_map::Entry::Vacant(entry) = sym_cache.entry(id) {
        entry.insert(store.get_symbol(id)?);
    }
    let Some(Some(sym)) = sym_cache.get(&id) else {
        return Ok(None);
    };
    if let std::collections::hash_map::Entry::Vacant(entry) = file_cache.entry(sym.file_id) {
        entry.insert(store.get_file(sym.file_id)?);
    }
    let Some(Some(file)) = file_cache.get(&sym.file_id) else {
        return Ok(None);
    };
    let call_lines = call_sites.get(&edge_key).cloned().unwrap_or_default();
    Ok(Some(GraphNeighbor {
        symbol_id: sym.id,
        name: sym.name.clone(),
        qualified_name: sym.qualified_name.clone(),
        kind: sym.kind,
        file_path: file.path.clone(),
        start_line: sym.start_line,
        end_line: sym.end_line,
        edge_kind,
        depth,
        call_lines,
    }))
}

fn sort_neighbors(neighbors: &mut [GraphNeighbor]) {
    neighbors.sort_by(|a, b| {
        edge_kind_rank(a.edge_kind)
            .cmp(&edge_kind_rank(b.edge_kind))
            .then_with(|| a.file_path.cmp(&b.file_path))
            .then_with(|| a.start_line.cmp(&b.start_line))
            .then_with(|| a.symbol_id.cmp(&b.symbol_id))
    });
}

#[allow(clippy::too_many_arguments)]
fn collect_neighbors<S: StorageEngine>(
    store: &S,
    call_sites: &HashMap<(SymbolId, SymbolId), Vec<u32>>,
    file_cache: &mut HashMap<FileId, Option<FileMeta>>,
    sym_cache: &mut HashMap<SymbolId, Option<Symbol>>,
    target_id: SymbolId,
    incoming: bool,
    depth: u8,
    max_edges: usize,
) -> Result<(Vec<GraphNeighbor>, usize)> {
    let raw_d1 = if incoming {
        store.get_incoming_edges(target_id)?
    } else {
        store.get_outgoing_edges(target_id)?
    };

    let mut dedup_d1: HashMap<SymbolId, EdgeKind> = HashMap::new();
    for edge in raw_d1 {
        let peer_id = if incoming { edge.from } else { edge.to };
        if peer_id == target_id {
            continue;
        }
        insert_preferred_edge(&mut dedup_d1, peer_id, edge.kind);
    }

    let mut d1_neighbors = Vec::with_capacity(dedup_d1.len());
    for (peer_id, kind) in dedup_d1 {
        let edge_key = if incoming {
            (peer_id, target_id)
        } else {
            (target_id, peer_id)
        };
        if let Some(neighbor) = hydrate_symbol(
            store, call_sites, file_cache, sym_cache, peer_id, edge_key, kind, 1,
        )? {
            d1_neighbors.push(neighbor);
        }
    }

    let total_d1 = d1_neighbors.len();
    sort_neighbors(&mut d1_neighbors);
    d1_neighbors.truncate(max_edges);

    if depth < 2 || d1_neighbors.len() >= max_edges {
        return Ok((d1_neighbors, total_d1));
    }

    let mut visited: HashSet<SymbolId> = HashSet::with_capacity(d1_neighbors.len() + 1);
    visited.insert(target_id);
    for n in &d1_neighbors {
        visited.insert(n.symbol_id);
    }

    let mut dedup_d2: HashMap<SymbolId, (EdgeKind, (SymbolId, SymbolId))> = HashMap::new();
    for n in &d1_neighbors {
        let raw_d2 = if incoming {
            store.get_incoming_edges(n.symbol_id)?
        } else {
            store.get_outgoing_edges(n.symbol_id)?
        };
        for edge in raw_d2 {
            let peer_id = if incoming { edge.from } else { edge.to };
            if visited.contains(&peer_id) {
                continue;
            }
            let edge_key = if incoming {
                (peer_id, n.symbol_id)
            } else {
                (n.symbol_id, peer_id)
            };
            match dedup_d2.get_mut(&peer_id) {
                Some((existing_kind, existing_key))
                    if edge_kind_rank(edge.kind) < edge_kind_rank(*existing_kind) =>
                {
                    *existing_kind = edge.kind;
                    *existing_key = edge_key;
                }
                Some(_) => {}
                None => {
                    dedup_d2.insert(peer_id, (edge.kind, edge_key));
                }
            }
        }
    }

    let mut d2_neighbors = Vec::with_capacity(dedup_d2.len());
    for (peer_id, (kind, edge_key)) in dedup_d2 {
        if let Some(neighbor) = hydrate_symbol(
            store, call_sites, file_cache, sym_cache, peer_id, edge_key, kind, 2,
        )? {
            d2_neighbors.push(neighbor);
        }
    }
    sort_neighbors(&mut d2_neighbors);
    let remaining = max_edges.saturating_sub(d1_neighbors.len());
    d2_neighbors.truncate(remaining);
    d1_neighbors.extend(d2_neighbors);

    Ok((d1_neighbors, total_d1))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{GraphDirection, GraphEngine, InspectRequest, LspQueryClient};
    use crate::error::{Result, SetuError};
    use crate::graph::resolve::SymbolTarget;
    use crate::lsp::client::{
        LspCallHierarchyItem, LspCapabilities, LspIncomingCall, LspLocation, LspOutgoingCall,
    };
    use crate::lsp::coords::{LspPosition, LspRange, path_to_file_uri};
    use crate::store::TurboStore;
    use crate::traits::StorageEngine;
    use crate::types::{
        EdgeKind, FileId, FileIndexBatch, FileMeta, GraphEdge, Language, Symbol, SymbolId,
        SymbolKind,
    };

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[derive(Default)]
    struct MockStats {
        caps: usize,
        prepare: usize,
        incoming: usize,
        outgoing: usize,
        references: usize,
    }

    struct MockLsp {
        caps: LspCapabilities,
        incoming_calls: Vec<LspIncomingCall>,
        outgoing_calls: Vec<LspOutgoingCall>,
        references: Vec<LspLocation>,
        prepare_error: Option<String>,
        stats: MockStats,
    }

    impl MockLsp {
        fn full() -> Self {
            Self {
                caps: LspCapabilities {
                    references: true,
                    definition: true,
                    call_hierarchy: true,
                },
                incoming_calls: Vec::new(),
                outgoing_calls: Vec::new(),
                references: Vec::new(),
                prepare_error: None,
                stats: MockStats::default(),
            }
        }
    }

    impl LspQueryClient for MockLsp {
        fn capabilities(&mut self, _lang: Language, _file_path: &Path) -> Result<LspCapabilities> {
            self.stats.caps += 1;
            Ok(self.caps)
        }

        fn references(
            &mut self,
            _lang: Language,
            _file_path: &Path,
            _pos: LspPosition,
            _include_declaration: bool,
        ) -> Result<Vec<LspLocation>> {
            self.stats.references += 1;
            Ok(self.references.clone())
        }

        fn prepare_call_hierarchy(
            &mut self,
            _lang: Language,
            file_path: &Path,
            pos: LspPosition,
        ) -> Result<Vec<LspCallHierarchyItem>> {
            self.stats.prepare += 1;
            if let Some(ref msg) = self.prepare_error {
                return Err(SetuError::Lsp(msg.clone()));
            }
            let uri = path_to_file_uri(file_path)?;
            Ok(vec![make_item("target", &uri, pos.line)])
        }

        fn incoming_calls(
            &mut self,
            _lang: Language,
            _file_path: &Path,
            _item: &LspCallHierarchyItem,
        ) -> Result<Vec<LspIncomingCall>> {
            self.stats.incoming += 1;
            Ok(self.incoming_calls.clone())
        }

        fn outgoing_calls(
            &mut self,
            _lang: Language,
            _file_path: &Path,
            _item: &LspCallHierarchyItem,
        ) -> Result<Vec<LspOutgoingCall>> {
            self.stats.outgoing += 1;
            Ok(self.outgoing_calls.clone())
        }
    }

    fn temp_workspace(label: &str) -> (PathBuf, PathBuf, TurboStore) {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "setu_graph_engine_test_{label}_{}_{id}",
            std::process::id()
        ));
        let repo = root.join("repo");
        let db = root.join("db");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&db).unwrap();
        let store = TurboStore::open(&db).unwrap();
        (repo, db, store)
    }

    fn make_range(line: u32) -> LspRange {
        LspRange {
            start: LspPosition { line, character: 0 },
            end: LspPosition { line, character: 4 },
        }
    }

    fn make_symbol(id: u32, file_id: u32, name: &str, start_line: u32, end_line: u32) -> Symbol {
        Symbol {
            id: SymbolId(id),
            file_id: FileId(file_id),
            name: name.to_string(),
            qualified_name: format!("mod::{name}"),
            kind: SymbolKind::Function,
            start_line,
            end_line,
            start_byte: 0,
            end_byte: 0,
            signature: format!("fn {name}()"),
            docstring: String::new(),
            is_test: false,
            is_public: true,
        }
    }

    fn seed_three_symbols(repo: &Path, store: &mut TurboStore) -> (String, String) {
        let src_dir = repo.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let file_path = src_dir.join("lib.rs");
        let content = "\
pub fn caller() {
    target();
}

pub fn target() {
    callee();
}

pub fn callee() {}
";
        std::fs::write(&file_path, content).unwrap();

        let file = FileMeta {
            id: FileId(0),
            path: "src/lib.rs".to_string(),
            language: Language::Rust,
            content_hash: 1,
            modified_unix_secs: 0,
            size_bytes: content.len() as u64,
        };
        let s_caller = make_symbol(1, 0, "caller", 0, 2);
        let s_target = make_symbol(2, 0, "target", 4, 6);
        let s_callee = make_symbol(3, 0, "callee", 8, 8);
        store
            .upsert_file_index(FileIndexBatch {
                file,
                symbols: vec![s_caller, s_target, s_callee],
                anchors: vec![],
                symbol_postings: vec![],
                trigram_postings: vec![],
                anchor_postings: vec![],
            })
            .unwrap();
        store.flush().unwrap();

        let uri = path_to_file_uri(&file_path).unwrap();
        (uri, "src/lib.rs".to_string())
    }

    fn make_item(name: &str, uri: &str, line: u32) -> LspCallHierarchyItem {
        use std::io::Cursor;
        use std::time::Duration;

        use crate::lsp::client::LspClient;
        use crate::lsp::transport::LspTransport;

        let body = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":[{{\"name\":\"{name}\",\"kind\":12,\
             \"uri\":\"{uri}\",\"range\":{{\"start\":{{\"line\":{line},\"character\":0}},\
             \"end\":{{\"line\":{line},\"character\":4}}}},\"selectionRange\":{{\"start\":\
             {{\"line\":{line},\"character\":0}},\"end\":{{\"line\":{line},\"character\":4}}}}}}]}}"
        );
        let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        let transport = LspTransport::from_io(Cursor::new(frame.into_bytes()), std::io::sink());
        let client = LspClient::from_transport(transport);
        client
            .prepare_call_hierarchy(
                uri,
                LspPosition { line, character: 0 },
                Duration::from_secs(1),
            )
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    #[test]
    fn cache_miss_persists_then_cache_hit_skips_lsp() {
        let (repo, db, mut store) = temp_workspace("miss_hit");
        let (uri, _) = seed_three_symbols(&repo, &mut store);

        let mut lsp = MockLsp::full();
        lsp.incoming_calls.push(LspIncomingCall {
            from: make_item("caller", &uri, 0),
            from_ranges: vec![make_range(1)],
        });
        lsp.outgoing_calls.push(LspOutgoingCall {
            to: make_item("callee", &uri, 8),
            from_ranges: vec![make_range(5)],
        });
        lsp.references.push(LspLocation {
            uri: uri.clone(),
            range: make_range(1),
        });

        let mut engine = GraphEngine::new(repo.clone());
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        let first = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(!first.from_cache);
        assert_eq!(lsp.stats.prepare, 1);
        assert_eq!(lsp.stats.incoming, 1);
        assert_eq!(lsp.stats.outgoing, 1);
        assert_eq!(lsp.stats.references, 1);
        assert_eq!(first.incoming.len(), 1);
        assert_eq!(first.incoming[0].symbol_id, SymbolId(1));
        assert_eq!(first.incoming[0].edge_kind, EdgeKind::Calls);
        assert_eq!(first.incoming[0].call_lines, vec![1]);
        assert_eq!(first.outgoing.len(), 1);
        assert_eq!(first.outgoing[0].symbol_id, SymbolId(3));
        assert_eq!(first.outgoing[0].call_lines, vec![5]);

        // Second inspect hits cache with 0 LSP calls.
        let mut lsp2 = MockLsp::full();
        let second = engine.inspect_symbol(&mut store, &mut lsp2, &req).unwrap();
        assert!(second.from_cache);
        assert_eq!(lsp2.stats.caps, 0);
        assert_eq!(lsp2.stats.prepare, 0);
        assert_eq!(lsp2.stats.incoming, 0);
        assert_eq!(lsp2.stats.outgoing, 0);
        assert_eq!(lsp2.stats.references, 0);
        assert_eq!(second.incoming, first.incoming);
        assert_eq!(second.outgoing, first.outgoing);

        // Disk persistence across restart.
        drop(engine);
        drop(store);
        let mut reopened_store = TurboStore::open(&db).unwrap();
        let mut fresh_engine = GraphEngine::new(repo.clone());
        let mut lsp3 = MockLsp::full();
        let third = fresh_engine
            .inspect_symbol(&mut reopened_store, &mut lsp3, &req)
            .unwrap();
        assert!(third.from_cache);
        assert_eq!(lsp3.stats.caps, 0);
        assert_eq!(third.incoming[0].symbol_id, first.incoming[0].symbol_id);
        assert_eq!(third.outgoing[0].symbol_id, first.outgoing[0].symbol_id);
        // Cold load from disk has no session call-site lines.
        assert!(third.incoming[0].call_lines.is_empty());
        assert!(third.outgoing[0].call_lines.is_empty());

        drop(reopened_store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn call_lines_capture_dedup_and_clear_on_invalidation() {
        let (repo, _db, mut store) = temp_workspace("call_lines");
        let (uri, _) = seed_three_symbols(&repo, &mut store);

        let mut lsp = MockLsp::full();
        lsp.incoming_calls.push(LspIncomingCall {
            from: make_item("caller", &uri, 0),
            from_ranges: vec![make_range(2), make_range(1), make_range(2)],
        });
        lsp.references.push(LspLocation {
            uri: uri.clone(),
            range: make_range(1),
        });
        lsp.references.push(LspLocation {
            uri: uri.clone(),
            range: make_range(0),
        });
        lsp.outgoing_calls.push(LspOutgoingCall {
            to: make_item("callee", &uri, 8),
            from_ranges: vec![make_range(6), make_range(5), make_range(6)],
        });

        let mut engine = GraphEngine::new(repo.clone());
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        let first = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert_eq!(first.incoming[0].call_lines, vec![0, 1, 2]);
        assert_eq!(first.outgoing[0].call_lines, vec![5, 6]);

        // Warm cache hit retains call_lines.
        let mut lsp_unused = MockLsp::full();
        let warm = engine
            .inspect_symbol(&mut store, &mut lsp_unused, &req)
            .unwrap();
        assert!(warm.from_cache);
        assert_eq!(warm.incoming[0].call_lines, vec![0, 1, 2]);
        assert_eq!(warm.outgoing[0].call_lines, vec![5, 6]);

        // Invalidation clears call_lines for the symbol.
        engine.invalidate_symbols(&[SymbolId(2)]);
        assert!(engine.call_sites.is_empty());

        // Clear session cache also clears call_lines; force_refresh repopulates from LSP.
        let mut lsp_refetch = MockLsp::full();
        lsp_refetch.incoming_calls.push(LspIncomingCall {
            from: make_item("caller", &uri, 0),
            from_ranges: vec![make_range(1)],
        });
        let mut req_refresh = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        req_refresh.force_refresh = true;
        let after_inval = engine
            .inspect_symbol(&mut store, &mut lsp_refetch, &req_refresh)
            .unwrap();
        assert_eq!(after_inval.incoming[0].call_lines, vec![1]);

        engine.clear_session_cache();
        assert!(engine.call_sites.is_empty());

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn direction_scoping_avoids_unrequested_lsp_calls() {
        let (repo, _db, mut store) = temp_workspace("dir_scope");
        seed_three_symbols(&repo, &mut store);

        let mut engine = GraphEngine::new(repo.clone());
        let mut lsp_in = MockLsp::full();
        let mut req_in = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        req_in.direction = GraphDirection::Incoming;
        engine
            .inspect_symbol(&mut store, &mut lsp_in, &req_in)
            .unwrap();
        assert_eq!(lsp_in.stats.incoming, 1);
        assert_eq!(lsp_in.stats.references, 1);
        assert_eq!(lsp_in.stats.outgoing, 0);

        let mut lsp_out = MockLsp::full();
        let mut req_out = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        req_out.direction = GraphDirection::Outgoing;
        engine
            .inspect_symbol(&mut store, &mut lsp_out, &req_out)
            .unwrap();
        assert_eq!(lsp_out.stats.outgoing, 1);
        assert_eq!(lsp_out.stats.incoming, 0);
        assert_eq!(lsp_out.stats.references, 0);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn session_empty_cache_and_invalidation() {
        let (repo, _db, mut store) = temp_workspace("empty_cache");
        seed_three_symbols(&repo, &mut store);

        let mut engine = GraphEngine::new(repo.clone());
        let mut lsp = MockLsp::full();
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));

        let r1 = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(!r1.from_cache);
        assert!(r1.incoming.is_empty());
        assert!(r1.outgoing.is_empty());
        assert_eq!(lsp.stats.prepare, 1);

        let r2 = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(r2.from_cache);
        assert_eq!(lsp.stats.prepare, 1);

        engine.invalidate_symbols(&[SymbolId(2)]);
        let r3 = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(!r3.from_cache);
        assert_eq!(lsp.stats.prepare, 2);

        engine.clear_session_cache();
        let r4 = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(!r4.from_cache);
        assert_eq!(lsp.stats.prepare, 3);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn depth_two_bfs_reads_only_from_store_without_lsp_fanout() {
        let (repo, _db, mut store) = temp_workspace("depth2");
        seed_three_symbols(&repo, &mut store);

        store
            .put_edges(
                SymbolId(1),
                &[GraphEdge {
                    from: SymbolId(1),
                    to: SymbolId(2),
                    kind: EdgeKind::Calls,
                }],
            )
            .unwrap();
        store
            .put_edges(
                SymbolId(2),
                &[GraphEdge {
                    from: SymbolId(2),
                    to: SymbolId(3),
                    kind: EdgeKind::Calls,
                }],
            )
            .unwrap();
        store.flush().unwrap();

        let mut engine = GraphEngine::new(repo.clone());
        let mut lsp = MockLsp::full();
        let mut req = InspectRequest::new(SymbolTarget::ById(SymbolId(1)));
        req.direction = GraphDirection::Outgoing;
        req.depth = 2;

        let res = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert!(res.from_cache);
        assert_eq!(lsp.stats.caps, 0);
        assert_eq!(res.outgoing.len(), 2);
        assert_eq!(res.outgoing[0].symbol_id, SymbolId(2));
        assert_eq!(res.outgoing[0].depth, 1);
        assert_eq!(res.outgoing[1].symbol_id, SymbolId(3));
        assert_eq!(res.outgoing[1].depth, 2);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn caps_fanout_excludes_self_loops_and_ignores_external_uris() {
        let (repo, _db, mut store) = temp_workspace("fanout");
        let src_dir = repo.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();
        let file_path = src_dir.join("many.rs");
        let mut content = String::from("pub fn target() {}\n");
        let mut symbols = vec![make_symbol(100, 0, "target", 0, 0)];
        for i in 0..30u32 {
            let line = i + 1;
            content.push_str(&format!("pub fn c{i}() {{ target(); }}\n"));
            symbols.push(make_symbol(i + 1, 0, &format!("c{i}"), line, line));
        }
        std::fs::write(&file_path, &content).unwrap();

        store
            .upsert_file_index(FileIndexBatch {
                file: FileMeta {
                    id: FileId(0),
                    path: "src/many.rs".to_string(),
                    language: Language::Rust,
                    content_hash: 2,
                    modified_unix_secs: 0,
                    size_bytes: content.len() as u64,
                },
                symbols,
                anchors: vec![],
                symbol_postings: vec![],
                trigram_postings: vec![],
                anchor_postings: vec![],
            })
            .unwrap();
        store.flush().unwrap();

        let uri = path_to_file_uri(&file_path).unwrap();
        let mut lsp = MockLsp::full();
        // Self-loop and out-of-repo URI must be ignored.
        lsp.incoming_calls.push(LspIncomingCall {
            from: make_item("target", &uri, 0),
            from_ranges: vec![],
        });
        lsp.incoming_calls.push(LspIncomingCall {
            from: make_item("ext", "file:///usr/lib/stdlib.rs", 5),
            from_ranges: vec![],
        });
        // Caller 1 appears in both incoming_calls and references -> Calls must win.
        lsp.incoming_calls.push(LspIncomingCall {
            from: make_item("c0", &uri, 1),
            from_ranges: vec![],
        });
        for i in 0..30u32 {
            lsp.references.push(LspLocation {
                uri: uri.clone(),
                range: make_range(i + 1),
            });
        }

        let mut engine = GraphEngine::new(repo.clone());
        let mut req = InspectRequest::new(SymbolTarget::ById(SymbolId(100)));
        req.direction = GraphDirection::Incoming;
        req.max_edges = 10;

        let res = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert_eq!(res.total_incoming, 30);
        assert_eq!(res.incoming.len(), 10);
        assert_eq!(res.incoming[0].symbol_id, SymbolId(1));
        assert_eq!(res.incoming[0].edge_kind, EdgeKind::Calls);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn partial_capability_sets_lsp_note_and_returns_references() {
        let (repo, _db, mut store) = temp_workspace("partial_caps");
        let (uri, _) = seed_three_symbols(&repo, &mut store);

        let mut lsp = MockLsp {
            caps: LspCapabilities {
                references: true,
                definition: false,
                call_hierarchy: false,
            },
            incoming_calls: vec![],
            outgoing_calls: vec![],
            references: vec![LspLocation {
                uri,
                range: make_range(1),
            }],
            prepare_error: None,
            stats: MockStats::default(),
        };

        let mut engine = GraphEngine::new(repo.clone());
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        let res = engine.inspect_symbol(&mut store, &mut lsp, &req).unwrap();
        assert_eq!(res.incoming.len(), 1);
        assert_eq!(res.incoming[0].edge_kind, EdgeKind::References);
        assert!(res.outgoing.is_empty());
        assert_eq!(
            res.lsp_note.as_deref(),
            Some("language server does not support callHierarchy; outgoing calls unavailable")
        );
        assert_eq!(lsp.stats.prepare, 0);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn lsp_error_propagates_without_polluting_session_cache() {
        let (repo, _db, mut store) = temp_workspace("lsp_err");
        seed_three_symbols(&repo, &mut store);

        let mut lsp = MockLsp::full();
        lsp.prepare_error = Some("server crashed".to_string());

        let mut engine = GraphEngine::new(repo.clone());
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));
        let err = engine
            .inspect_symbol(&mut store, &mut lsp, &req)
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));

        // Retry with healthy server must re-query LSP.
        let mut healthy = MockLsp::full();
        let res = engine
            .inspect_symbol(&mut store, &mut healthy, &req)
            .unwrap();
        assert!(!res.from_cache);
        assert_eq!(healthy.stats.prepare, 1);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn waits_for_indexing_and_avoids_caching_unready_empty_graph() {
        struct IndexingMockLsp {
            indexing: bool,
            become_ready: bool,
            uri: String,
            prepare_calls: usize,
            wait_calls: usize,
        }

        impl LspQueryClient for IndexingMockLsp {
            fn capabilities(
                &mut self,
                _lang: Language,
                _file_path: &Path,
            ) -> Result<LspCapabilities> {
                Ok(LspCapabilities {
                    references: true,
                    definition: true,
                    call_hierarchy: true,
                })
            }

            fn references(
                &mut self,
                _lang: Language,
                _file_path: &Path,
                _pos: LspPosition,
                _include_declaration: bool,
            ) -> Result<Vec<LspLocation>> {
                if self.indexing {
                    Ok(vec![])
                } else {
                    Ok(vec![LspLocation {
                        uri: self.uri.clone(),
                        range: make_range(1),
                    }])
                }
            }

            fn prepare_call_hierarchy(
                &mut self,
                _lang: Language,
                _file_path: &Path,
                pos: LspPosition,
            ) -> Result<Vec<LspCallHierarchyItem>> {
                self.prepare_calls += 1;
                if self.indexing {
                    Ok(vec![])
                } else {
                    Ok(vec![make_item("target", &self.uri, pos.line)])
                }
            }

            fn incoming_calls(
                &mut self,
                _lang: Language,
                _file_path: &Path,
                _item: &LspCallHierarchyItem,
            ) -> Result<Vec<LspIncomingCall>> {
                Ok(vec![])
            }

            fn outgoing_calls(
                &mut self,
                _lang: Language,
                _file_path: &Path,
                _item: &LspCallHierarchyItem,
            ) -> Result<Vec<LspOutgoingCall>> {
                Ok(vec![])
            }

            fn is_indexing(&self, _lang: Language, _file_path: &Path) -> bool {
                self.indexing
            }

            fn wait_until_ready(&mut self, _lang: Language, _file_path: &Path) -> bool {
                self.wait_calls += 1;
                if self.become_ready {
                    self.indexing = false;
                    true
                } else {
                    false
                }
            }
        }

        let (repo, _db, mut store) = temp_workspace("indexing_retry");
        let (uri, _) = seed_three_symbols(&repo, &mut store);
        let mut engine = GraphEngine::new(repo.clone());
        let req = InspectRequest::new(SymbolTarget::ById(SymbolId(2)));

        // Case 1: server stays unready -> must NOT cache empty 0/0 result.
        let mut stuck = IndexingMockLsp {
            indexing: true,
            become_ready: false,
            uri: uri.clone(),
            prepare_calls: 0,
            wait_calls: 0,
        };
        let res = engine.inspect_symbol(&mut store, &mut stuck, &req).unwrap();
        assert_eq!(stuck.wait_calls, 1);
        assert!(res.incoming.is_empty());
        assert!(res.lsp_note.as_deref().unwrap().contains("not cached"));

        // Case 2: next call retries, waits until ready, and discovers caller.
        let mut recovering = IndexingMockLsp {
            indexing: true,
            become_ready: true,
            uri,
            prepare_calls: 0,
            wait_calls: 0,
        };
        let res = engine
            .inspect_symbol(&mut store, &mut recovering, &req)
            .unwrap();
        assert_eq!(recovering.wait_calls, 1);
        assert_eq!(recovering.prepare_calls, 2);
        assert_eq!(res.incoming.len(), 1);
        assert!(!res.from_cache);

        drop(store);
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }
}
