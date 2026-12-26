//! Compact MCP tool schemas, argument validation, and token-efficient plain-text formatting.

use std::path::Path;

use serde_json::{Value, json};

use crate::graph::resolve::SymbolTarget;
use crate::graph::{GraphDirection, GraphEngine, GraphNeighbor, InspectRequest, InspectResult};
use crate::lsp::LspPool;
use crate::mcp::snippets::{format_anchor_window, format_symbol_snippet, read_single_line};
use crate::search::{
    AnchorHit, AnchorSearchQuery, MatchTier, RepoMapRequest, ResolvedAnchorOwner, SymbolHit,
    SymbolSearchQuery,
};
use crate::types::{AnchorScope, EdgeKind, SymbolId, SymbolKind};
use crate::workspace::WorkspaceIndex;

const VALID_KINDS: &str = "function|method|struct|class|enum|trait|interface|type_alias|const|static|module|component|macro";
const VALID_SCOPES: &str = "ui_text|i18n|route|config_env|error_msg|docs";
const VALID_DIRECTIONS: &str = "both|incoming|outgoing";
const VALID_MODES: &str = "auto|symbol|anchor";

const SYMBOL_SNIPPET_TOP_N: usize = 3;
const SYMBOL_SNIPPET_MAX_LINES: usize = 15;
const ANCHOR_SNIPPET_TOP_N: usize = 2;
const ANCHOR_SNIPPET_RADIUS: u32 = 2;
const ANCHOR_AUTO_MIN_SCORE: f32 = 40.0;
const BATCH_MAX_QUERIES: usize = 8;
const BATCH_LIMIT_CAP: usize = 5;
const BATCH_SYMBOL_SNIPPET_TOP_N: usize = 1;
const BATCH_SYMBOL_SNIPPET_MAX_LINES: usize = 12;
const BATCH_ANCHOR_SNIPPET_TOP_N: usize = 1;
const INSPECT_TARGET_MAX_LINES: usize = 15;
const INSPECT_CALLSITE_MAX_LINES: usize = 2;

/// Returns compact MCP `tools/list` schema definitions for all 3 Setu tools.
pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_repo_map",
            "description": "Centrality-ranked AST map with 1-based line ranges. Use first for repo orientation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path_prefix": { "type": "string" },
                    "max_tokens": { "type": "integer", "default": 2000 },
                    "include_tests": { "type": "boolean", "default": false }
                }
            }
        },
        {
            "name": "search",
            "description": "Unified AST symbol & anchor search (UI, routes, config, errors, docs) with 1-based snippets. Pass `queries` (array) to batch multiple lookups in one call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "queries": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 8 },
                    "mode": { "type": "string", "enum": ["auto", "symbol", "anchor"], "default": "auto" },
                    "kind": { "type": "string", "description": VALID_KINDS },
                    "scope": { "type": "string", "description": VALID_SCOPES },
                    "path_prefix": { "type": "string" },
                    "include_tests": { "type": "boolean", "default": true },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 },
                    "include_code": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "inspect_symbol",
            "description": "Use ONLY for caller/callee/reference call-graph or refactor blast-radius analysis (not for ordinary symbol or text lookups). Returns 1-based lines and call-site snippets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol_id": { "type": "integer" },
                    "name": { "type": "string" },
                    "file_path": { "type": "string" },
                    "direction": { "type": "string", "enum": ["both", "incoming", "outgoing"], "default": "both" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 2, "default": 1 },
                    "max_edges": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "force_refresh": { "type": "boolean", "default": false },
                    "include_code": { "type": "boolean", "default": true }
                }
            }
        }
    ])
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true
    })
}

fn parse_symbol_kind(raw: &str) -> Result<SymbolKind, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "function" | "fn" => Ok(SymbolKind::Function),
        "method" => Ok(SymbolKind::Method),
        "struct" => Ok(SymbolKind::Struct),
        "class" => Ok(SymbolKind::Class),
        "enum" => Ok(SymbolKind::Enum),
        "trait" => Ok(SymbolKind::Trait),
        "interface" => Ok(SymbolKind::Interface),
        "type_alias" | "type" => Ok(SymbolKind::TypeAlias),
        "const" => Ok(SymbolKind::Const),
        "static" => Ok(SymbolKind::Static),
        "module" | "mod" => Ok(SymbolKind::Module),
        "component" => Ok(SymbolKind::Component),
        "macro" => Ok(SymbolKind::Macro),
        other => Err(format!(
            "invalid kind '{other}'; expected one of: {VALID_KINDS}"
        )),
    }
}

fn parse_anchor_scope(raw: &str) -> Result<AnchorScope, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ui_text" => Ok(AnchorScope::UiText),
        "i18n" => Ok(AnchorScope::I18n),
        "route" => Ok(AnchorScope::Route),
        "config_env" => Ok(AnchorScope::ConfigEnv),
        "error_msg" => Ok(AnchorScope::ErrorMsg),
        "docs" => Ok(AnchorScope::Docs),
        other => Err(format!(
            "invalid scope '{other}'; expected one of: {VALID_SCOPES}"
        )),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Auto,
    Symbol,
    Anchor,
}

fn parse_search_mode(raw: &str) -> Result<SearchMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(SearchMode::Auto),
        "symbol" => Ok(SearchMode::Symbol),
        "anchor" => Ok(SearchMode::Anchor),
        other => Err(format!(
            "invalid mode '{other}'; expected one of: {VALID_MODES}"
        )),
    }
}

fn kind_label(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "function",
        SymbolKind::Method => "method",
        SymbolKind::Struct => "struct",
        SymbolKind::Class => "class",
        SymbolKind::Enum => "enum",
        SymbolKind::Trait => "trait",
        SymbolKind::Interface => "interface",
        SymbolKind::TypeAlias => "type_alias",
        SymbolKind::Const => "const",
        SymbolKind::Static => "static",
        SymbolKind::Module => "module",
        SymbolKind::Component => "component",
        SymbolKind::Macro => "macro",
    }
}

fn scope_label(scope: AnchorScope) -> &'static str {
    match scope {
        AnchorScope::UiText => "ui_text",
        AnchorScope::I18n => "i18n",
        AnchorScope::Route => "route",
        AnchorScope::ConfigEnv => "config_env",
        AnchorScope::ErrorMsg => "error_msg",
        AnchorScope::Docs => "docs",
    }
}

fn tier_label(tier: MatchTier) -> &'static str {
    match tier {
        MatchTier::Exact => "exact",
        MatchTier::Prefix => "prefix",
        MatchTier::FullText => "full_text",
        MatchTier::Trigram => "trigram",
    }
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("parameter '{key}' must be a string")),
    }
}

fn optional_usize(args: &Value, key: &str, default: usize) -> Result<usize, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| format!("parameter '{key}' must be a non-negative integer")),
        Some(_) => Err(format!("parameter '{key}' must be an integer")),
    }
}

fn optional_bool(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(format!("parameter '{key}' must be a boolean")),
    }
}

fn parse_search_queries(args: &Value) -> Result<Vec<&str>, String> {
    if let Some(val) = args.get("queries")
        && !val.is_null()
    {
        let arr = val
            .as_array()
            .ok_or_else(|| "parameter 'queries' must be an array of strings".to_string())?;
        if arr.is_empty() {
            return Err("parameter 'queries' must contain 1 to 8 non-empty strings".to_string());
        }
        if arr.len() > BATCH_MAX_QUERIES {
            return Err(format!(
                "parameter 'queries' exceeds maximum of {BATCH_MAX_QUERIES} items"
            ));
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let raw = item
                .as_str()
                .ok_or_else(|| "parameter 'queries' items must be strings".to_string())?;
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("parameter 'queries' items must be non-empty strings".to_string());
            }
            out.push(trimmed);
        }
        return Ok(out);
    }

    match args.get("query") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Err("parameter 'query' must be non-empty".to_string())
            } else {
                Ok(vec![trimmed])
            }
        }
        Some(Value::Null) | None => {
            Err("invalid input: provide non-empty 'query' or 'queries' (1..=8)".to_string())
        }
        Some(_) => Err("parameter 'query' must be a string".to_string()),
    }
}

fn optional_u32(args: &Value, key: &str) -> Result<Option<u32>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .map(Some)
            .ok_or_else(|| format!("parameter '{key}' must be a u32 integer")),
        Some(_) => Err(format!("parameter '{key}' must be an integer")),
    }
}

fn parse_direction(raw: &str) -> Result<GraphDirection, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "both" => Ok(GraphDirection::Both),
        "incoming" => Ok(GraphDirection::Incoming),
        "outgoing" => Ok(GraphDirection::Outgoing),
        other => Err(format!(
            "invalid direction '{other}'; expected one of: {VALID_DIRECTIONS}"
        )),
    }
}

fn edge_kind_label(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Calls => "calls",
        EdgeKind::References => "references",
        EdgeKind::Implements => "implements",
        EdgeKind::Imports => "imports",
        EdgeKind::TypeOf => "type_of",
    }
}

struct ParsedInspectArgs<'a> {
    target: SymbolTarget<'a>,
    direction: GraphDirection,
    depth: u8,
    max_edges: usize,
    force_refresh: bool,
    include_code: bool,
}

fn parse_inspect_args(args: &Value) -> Result<ParsedInspectArgs<'_>, String> {
    let symbol_id = optional_u32(args, "symbol_id")?;
    let name = optional_str(args, "name")?;
    let file_path = optional_str(args, "file_path")?;

    let target = if let Some(id) = symbol_id {
        SymbolTarget::ById(SymbolId(id))
    } else if let Some(raw_name) = name {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Err("invalid input: provide symbol_id or a non-empty name".to_string());
        }
        SymbolTarget::ByName {
            name: trimmed,
            file_path,
        }
    } else {
        return Err("invalid input: provide symbol_id or a non-empty name".to_string());
    };

    let direction = match optional_str(args, "direction")? {
        Some(raw) => parse_direction(raw)?,
        None => GraphDirection::Both,
    };
    let depth_raw = optional_usize(args, "depth", 1)?;
    let depth = u8::try_from(depth_raw.clamp(1, 2)).unwrap_or(1);
    let max_edges = optional_usize(args, "max_edges", 20)?.clamp(1, 50);
    let force_refresh = optional_bool(args, "force_refresh", false)?;
    let include_code = optional_bool(args, "include_code", true)?;

    Ok(ParsedInspectArgs {
        target,
        direction,
        depth,
        max_edges,
        force_refresh,
        include_code,
    })
}

const MAX_CALL_LINES: usize = 5;

fn format_call_lines(call_lines: &[u32]) -> String {
    let shown: Vec<String> = call_lines
        .iter()
        .take(MAX_CALL_LINES)
        .map(|l| format!("L{}", l.saturating_add(1)))
        .collect();
    if call_lines.len() > MAX_CALL_LINES {
        format!(
            ", at {},+{}",
            shown.join(","),
            call_lines.len() - MAX_CALL_LINES
        )
    } else {
        format!(", at {}", shown.join(","))
    }
}

fn format_neighbor_line(n: &GraphNeighbor) -> String {
    let at = if n.call_lines.is_empty() {
        String::new()
    } else {
        format_call_lines(&n.call_lines)
    };
    format!(
        "  [sym:{}] {}:{}-{} ({}, d{}{}) {}",
        n.symbol_id.0,
        n.file_path,
        n.start_line.saturating_add(1),
        n.end_line.saturating_add(1),
        edge_kind_label(n.edge_kind),
        n.depth,
        at,
        n.qualified_name
    )
}

fn format_neighbor_with_code(
    root: &Path,
    n: &GraphNeighbor,
    call_site_file: &str,
    include_code: bool,
) -> String {
    let mut out = format_neighbor_line(n);
    if !include_code {
        return out;
    }

    if !n.call_lines.is_empty() && n.depth == 1 {
        let mut emitted = 0usize;
        for &line_idx in n.call_lines.iter().take(INSPECT_CALLSITE_MAX_LINES) {
            if let Some(src) = read_single_line(root, call_site_file, line_idx) {
                out.push_str(&format!("\n    L{} | {src}", line_idx.saturating_add(1)));
                emitted += 1;
            }
        }
        if emitted > 0 {
            return out;
        }
    }

    if let Some(def_src) = read_single_line(root, &n.file_path, n.start_line) {
        out.push_str(&format!(
            "\n    L{} | {def_src}",
            n.start_line.saturating_add(1)
        ));
    }
    out
}

/// Formats an `InspectResult` with 1-based line numbers and optional inline snippets.
pub(crate) fn format_inspect_result(
    res: &InspectResult,
    direction: GraphDirection,
    repo_root: &Path,
    include_code: bool,
) -> String {
    let source = if res.from_cache { "cache" } else { "lsp" };
    let mut out = format!(
        "[sym:{}] {} ({}) {}:{}-{} [{source}]",
        res.target.id.0,
        res.target.qualified_name,
        kind_label(res.target.kind),
        res.target_file_path,
        res.target.start_line.saturating_add(1),
        res.target.end_line.saturating_add(1),
    );

    if let Some(ref note) = res.lsp_note {
        out.push_str(&format!("\nnote: {note}"));
    }

    if include_code
        && let Some(snip) = format_symbol_snippet(
            repo_root,
            &res.target_file_path,
            res.target.start_line,
            res.target.end_line,
            INSPECT_TARGET_MAX_LINES,
        )
    {
        out.push('\n');
        out.push_str(&snip);
    }

    if matches!(direction, GraphDirection::Both | GraphDirection::Incoming) {
        out.push_str(&format!(
            "\nIncoming ({}/{}):",
            res.incoming.len(),
            res.total_incoming
        ));
        if res.incoming.is_empty() {
            out.push_str("\n  (none)");
        } else {
            for n in &res.incoming {
                out.push('\n');
                out.push_str(&format_neighbor_with_code(
                    repo_root,
                    n,
                    &n.file_path,
                    include_code,
                ));
            }
        }
    }

    if matches!(direction, GraphDirection::Both | GraphDirection::Outgoing) {
        out.push_str(&format!(
            "\nOutgoing ({}/{}):",
            res.outgoing.len(),
            res.total_outgoing
        ));
        if res.outgoing.is_empty() {
            out.push_str("\n  (none)");
        } else {
            for n in &res.outgoing {
                out.push('\n');
                out.push_str(&format_neighbor_with_code(
                    repo_root,
                    n,
                    &res.target_file_path,
                    include_code,
                ));
            }
        }
    }

    out
}

/// Dispatches an MCP `tools/call` invocation to `workspace` and formats the result as a compact
/// MCP `content` payload.
pub(crate) fn call_tool(
    workspace: &mut WorkspaceIndex,
    graph: &mut GraphEngine,
    lsp: &mut LspPool,
    name: &str,
    args: &Value,
) -> Value {
    match name {
        "get_repo_map" => handle_get_repo_map(workspace, args),
        "search" => handle_search(workspace, args),
        "inspect_symbol" => handle_inspect_symbol(workspace, graph, lsp, args),
        other => tool_err(format!(
            "unknown tool '{other}'; available tools: get_repo_map, search, inspect_symbol"
        )),
    }
}

fn handle_inspect_symbol(
    workspace: &mut WorkspaceIndex,
    graph: &mut GraphEngine,
    lsp: &mut LspPool,
    args: &Value,
) -> Value {
    let parsed = match parse_inspect_args(args) {
        Ok(p) => p,
        Err(msg) => return tool_err(msg),
    };

    let req = InspectRequest {
        target: parsed.target,
        direction: parsed.direction,
        depth: parsed.depth,
        max_edges: parsed.max_edges,
        force_refresh: parsed.force_refresh,
    };

    let repo_root = workspace.repo_root().to_path_buf();
    match workspace.inspect_symbol(graph, lsp, &req) {
        Ok(res) => tool_ok(format_inspect_result(
            &res,
            parsed.direction,
            &repo_root,
            parsed.include_code,
        )),
        Err(err) => tool_err(err.to_string()),
    }
}

fn handle_get_repo_map(workspace: &WorkspaceIndex, args: &Value) -> Value {
    let path_prefix = match optional_str(args, "path_prefix") {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let max_tokens = match optional_usize(args, "max_tokens", 2_000) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let include_tests = match optional_bool(args, "include_tests", false) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };

    match workspace.get_repo_map(&RepoMapRequest {
        path_prefix,
        max_tokens,
        include_tests,
    }) {
        Ok(res) => {
            let mut text = res.rendered;
            if res.truncated {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&format!(
                    "# truncated (showing {}/{} files)\n",
                    res.files_included, res.total_files_matched
                ));
            }
            tool_ok(text)
        }
        Err(err) => tool_err(err.to_string()),
    }
}

fn query_looks_like_anchor(query: &str) -> bool {
    let trimmed = query.trim();
    trimmed.starts_with('/')
        || trimmed.contains(char::is_whitespace)
        || trimmed.contains(['"', '\''])
        || (trimmed.contains('.') && !trimmed.contains("::"))
}

fn should_run_anchors_in_auto(query: &str, sym_hits: &[SymbolHit]) -> bool {
    if query_looks_like_anchor(query) {
        return true;
    }
    !sym_hits
        .iter()
        .any(|h| matches!(h.match_tier, MatchTier::Exact | MatchTier::Prefix))
}

struct SearchRenderOpts {
    limit: usize,
    sym_snippet_top_n: usize,
    sym_snippet_max_lines: usize,
    anc_snippet_top_n: usize,
}

fn format_symbol_hits(
    root: &Path,
    hits: &[SymbolHit],
    include_code: bool,
    snippet_top_n: usize,
    snippet_max_lines: usize,
) -> String {
    let mut out = String::with_capacity(hits.len() * 128);
    for (i, h) in hits.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let sig = h.signature.replace('\n', " ");
        let display = if sig.trim().is_empty() {
            h.name.as_str()
        } else {
            sig.trim()
        };
        if h.qualified_name != h.name {
            out.push_str(&format!(
                "[sym:{}] {}:{}-{} ({}, {}) {} | {}",
                h.symbol_id.0,
                h.file_path,
                h.start_line.saturating_add(1),
                h.end_line.saturating_add(1),
                kind_label(h.kind),
                tier_label(h.match_tier),
                h.qualified_name,
                display
            ));
        } else {
            out.push_str(&format!(
                "[sym:{}] {}:{}-{} ({}, {}) {}",
                h.symbol_id.0,
                h.file_path,
                h.start_line.saturating_add(1),
                h.end_line.saturating_add(1),
                kind_label(h.kind),
                tier_label(h.match_tier),
                display
            ));
        }
        if include_code
            && i < snippet_top_n
            && let Some(snip) = format_symbol_snippet(
                root,
                &h.file_path,
                h.start_line,
                h.end_line,
                snippet_max_lines,
            )
        {
            out.push('\n');
            out.push_str(&snip);
        }
    }
    out
}

fn format_anchor_hits(
    root: &Path,
    hits: &[AnchorHit],
    include_code: bool,
    snippet_top_n: usize,
    force_snippets: bool,
) -> String {
    let mut out = String::with_capacity(hits.len() * 128);
    for (i, h) in hits.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let owner = match &h.owner {
            ResolvedAnchorOwner::Symbol {
                qualified_name,
                start_line,
                end_line,
                ..
            } => format!(
                "{qualified_name}(L{}-{})",
                start_line.saturating_add(1),
                end_line.saturating_add(1)
            ),
            ResolvedAnchorOwner::Structural(tag) => tag.clone(),
        };
        let text = h.text.replace('\n', " ");
        out.push_str(&format!(
            "[{}] {}:{} owner={} \"{}\"",
            scope_label(h.scope),
            h.file_path,
            h.line.saturating_add(1),
            owner,
            text.trim()
        ));
        let score_ok = force_snippets || h.score >= ANCHOR_AUTO_MIN_SCORE;
        if include_code
            && i < snippet_top_n
            && score_ok
            && let Some(window) =
                format_anchor_window(root, &h.file_path, h.line, ANCHOR_SNIPPET_RADIUS)
        {
            out.push('\n');
            out.push_str(&window);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn execute_single_search(
    workspace: &WorkspaceIndex,
    query: &str,
    mode: SearchMode,
    kind: Option<SymbolKind>,
    scope: Option<AnchorScope>,
    path_prefix: Option<&str>,
    include_tests: bool,
    include_code: bool,
    opts: &SearchRenderOpts,
) -> Result<String, String> {
    let (explicit_symbols, explicit_anchors, smart_auto) = match mode {
        SearchMode::Symbol => (true, false, false),
        SearchMode::Anchor => (false, true, false),
        SearchMode::Auto => match (kind.is_some(), scope.is_some()) {
            (true, false) => (true, false, false),
            (false, true) => (false, true, false),
            (false, false) => (true, false, true),
            (true, true) => (true, true, false),
        },
    };

    let root = workspace.repo_root();
    let sym_hits = if explicit_symbols {
        workspace
            .search_symbols(&SymbolSearchQuery {
                query,
                limit: opts.limit,
                kind,
                language: None,
                path_prefix,
                include_tests,
            })
            .map_err(|err| err.to_string())?
    } else {
        Vec::new()
    };

    let run_anchors = if smart_auto {
        should_run_anchors_in_auto(query, &sym_hits)
    } else {
        explicit_anchors
    };

    let anc_limit = if explicit_symbols {
        opts.limit.min(5)
    } else {
        opts.limit
    };
    let mut anc_hits = if run_anchors {
        workspace
            .search_anchored(&AnchorSearchQuery {
                query,
                limit: anc_limit,
                scope,
                path_prefix,
                include_tests,
            })
            .map_err(|err| err.to_string())?
    } else {
        Vec::new()
    };

    if explicit_symbols && run_anchors && mode == SearchMode::Auto {
        anc_hits.retain(|h| h.score >= ANCHOR_AUTO_MIN_SCORE);
    }

    let force_anchor_snippets = mode == SearchMode::Anchor;

    if explicit_symbols && !run_anchors {
        if sym_hits.is_empty() {
            return Ok("no symbols matched".to_string());
        }
        return Ok(format_symbol_hits(
            root,
            &sym_hits,
            include_code,
            opts.sym_snippet_top_n,
            opts.sym_snippet_max_lines,
        ));
    }

    if run_anchors && !explicit_symbols {
        if anc_hits.is_empty() {
            return Ok("no anchors matched".to_string());
        }
        return Ok(format_anchor_hits(
            root,
            &anc_hits,
            include_code,
            opts.anc_snippet_top_n,
            force_anchor_snippets,
        ));
    }

    if sym_hits.is_empty() && anc_hits.is_empty() {
        return Ok("no matches".to_string());
    }

    let mut sections = Vec::with_capacity(2);
    if !sym_hits.is_empty() {
        if anc_hits.is_empty() {
            return Ok(format_symbol_hits(
                root,
                &sym_hits,
                include_code,
                opts.sym_snippet_top_n,
                opts.sym_snippet_max_lines,
            ));
        }
        sections.push(format!(
            "Symbols:\n{}",
            format_symbol_hits(
                root,
                &sym_hits,
                include_code,
                opts.sym_snippet_top_n,
                opts.sym_snippet_max_lines,
            )
        ));
    }
    if !anc_hits.is_empty() {
        sections.push(format!(
            "Anchors:\n{}",
            format_anchor_hits(
                root,
                &anc_hits,
                include_code,
                opts.anc_snippet_top_n,
                force_anchor_snippets,
            )
        ));
    }
    Ok(sections.join("\n\n"))
}

fn handle_search(workspace: &WorkspaceIndex, args: &Value) -> Value {
    let queries = match parse_search_queries(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let mode = match optional_str(args, "mode") {
        Ok(Some(raw)) => match parse_search_mode(raw) {
            Ok(m) => m,
            Err(msg) => return tool_err(msg),
        },
        Ok(None) => SearchMode::Auto,
        Err(msg) => return tool_err(msg),
    };
    let kind = match optional_str(args, "kind") {
        Ok(Some(raw)) => match parse_symbol_kind(raw) {
            Ok(k) => Some(k),
            Err(msg) => return tool_err(msg),
        },
        Ok(None) => None,
        Err(msg) => return tool_err(msg),
    };
    let scope = match optional_str(args, "scope") {
        Ok(Some(raw)) => match parse_anchor_scope(raw) {
            Ok(s) => Some(s),
            Err(msg) => return tool_err(msg),
        },
        Ok(None) => None,
        Err(msg) => return tool_err(msg),
    };
    let path_prefix = match optional_str(args, "path_prefix") {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let include_tests = match optional_bool(args, "include_tests", true) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let limit = match optional_usize(args, "limit", 10) {
        Ok(v) => v.clamp(1, 50),
        Err(msg) => return tool_err(msg),
    };
    let include_code = match optional_bool(args, "include_code", true) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };

    if queries.len() == 1 {
        let opts = SearchRenderOpts {
            limit,
            sym_snippet_top_n: SYMBOL_SNIPPET_TOP_N,
            sym_snippet_max_lines: SYMBOL_SNIPPET_MAX_LINES,
            anc_snippet_top_n: ANCHOR_SNIPPET_TOP_N,
        };
        return match execute_single_search(
            workspace,
            queries[0],
            mode,
            kind,
            scope,
            path_prefix,
            include_tests,
            include_code,
            &opts,
        ) {
            Ok(text) => tool_ok(text),
            Err(err) => tool_err(err),
        };
    }

    let opts = SearchRenderOpts {
        limit: limit.min(BATCH_LIMIT_CAP),
        sym_snippet_top_n: BATCH_SYMBOL_SNIPPET_TOP_N,
        sym_snippet_max_lines: BATCH_SYMBOL_SNIPPET_MAX_LINES,
        anc_snippet_top_n: BATCH_ANCHOR_SNIPPET_TOP_N,
    };
    let mut blocks = Vec::with_capacity(queries.len());
    for q in queries {
        match execute_single_search(
            workspace,
            q,
            mode,
            kind,
            scope,
            path_prefix,
            include_tests,
            include_code,
            &opts,
        ) {
            Ok(text) => blocks.push(format!("== {q} ==\n{text}")),
            Err(err) => return tool_err(err),
        }
    }
    tool_ok(blocks.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileId, Symbol};

    #[test]
    fn tool_definitions_exposes_three_compact_tools() {
        let defs = tool_definitions();
        let arr = defs.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        let names: Vec<&str> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["get_repo_map", "search", "inspect_symbol"]);
        let compact = serde_json::to_string(&defs).unwrap();
        assert!(
            compact.len() < 1_850,
            "tools/list exceeded 1850B budget: {} bytes",
            compact.len()
        );
    }

    #[test]
    fn parse_inspect_args_validates_target_and_direction() {
        assert!(parse_inspect_args(&json!({})).is_err());
        assert!(parse_inspect_args(&json!({ "name": "   " })).is_err());
        assert!(parse_inspect_args(&json!({ "name": "foo", "direction": "sideways" })).is_err());

        let by_id_json = json!({
            "symbol_id": 42,
            "direction": "incoming",
            "depth": 2,
            "max_edges": 5,
            "force_refresh": true
        });
        let by_id = parse_inspect_args(&by_id_json).unwrap();
        assert_eq!(by_id.target, SymbolTarget::ById(SymbolId(42)));
        assert_eq!(by_id.direction, GraphDirection::Incoming);
        assert_eq!(by_id.depth, 2);
        assert_eq!(by_id.max_edges, 5);
        assert!(by_id.force_refresh);

        let by_name_json = json!({
            "name": "TurboStore",
            "file_path": "src/store/turbo.rs"
        });
        let by_name = parse_inspect_args(&by_name_json).unwrap();
        assert_eq!(
            by_name.target,
            SymbolTarget::ByName {
                name: "TurboStore",
                file_path: Some("src/store/turbo.rs")
            }
        );
        assert_eq!(by_name.direction, GraphDirection::Both);
        assert_eq!(by_name.depth, 1);
        assert_eq!(by_name.max_edges, 20);
        assert!(!by_name.force_refresh);
    }

    #[test]
    fn format_inspect_result_uses_one_based_lines() {
        let res = InspectResult {
            target: Symbol {
                id: SymbolId(7),
                file_id: FileId(1),
                name: "target".to_string(),
                qualified_name: "app::target".to_string(),
                kind: SymbolKind::Function,
                start_line: 9,
                end_line: 14,
                start_byte: 0,
                end_byte: 100,
                signature: "fn target()".to_string(),
                docstring: String::new(),
                is_test: false,
                is_public: true,
            },
            target_file_path: "src/app.rs".to_string(),
            incoming: vec![GraphNeighbor {
                symbol_id: SymbolId(3),
                name: "caller".to_string(),
                qualified_name: "app::caller".to_string(),
                kind: SymbolKind::Function,
                file_path: "src/main.rs".to_string(),
                start_line: 0,
                end_line: 4,
                edge_kind: EdgeKind::Calls,
                depth: 1,
                call_lines: vec![],
            }],
            outgoing: Vec::new(),
            total_incoming: 2,
            total_outgoing: 0,
            from_cache: true,
            lsp_note: Some("partial hierarchy".to_string()),
        };

        let formatted =
            format_inspect_result(&res, GraphDirection::Both, Path::new("/nonexistent"), false);
        assert_eq!(
            formatted,
            concat!(
                "[sym:7] app::target (function) src/app.rs:10-15 [cache]\n",
                "note: partial hierarchy\n",
                "Incoming (1/2):\n",
                "  [sym:3] src/main.rs:1-5 (calls, d1) app::caller\n",
                "Outgoing (0/0):\n",
                "  (none)"
            )
        );
    }

    #[test]
    fn format_inspect_result_formats_call_lines_and_caps_at_five() {
        let base_target = Symbol {
            id: SymbolId(7),
            file_id: FileId(1),
            name: "target".to_string(),
            qualified_name: "app::target".to_string(),
            kind: SymbolKind::Function,
            start_line: 9,
            end_line: 14,
            start_byte: 0,
            end_byte: 100,
            signature: "fn target()".to_string(),
            docstring: String::new(),
            is_test: false,
            is_public: true,
        };
        let res = InspectResult {
            target: base_target,
            target_file_path: "src/app.rs".to_string(),
            incoming: vec![
                GraphNeighbor {
                    symbol_id: SymbolId(3),
                    name: "caller_a".to_string(),
                    qualified_name: "app::caller_a".to_string(),
                    kind: SymbolKind::Function,
                    file_path: "src/a.rs".to_string(),
                    start_line: 0,
                    end_line: 20,
                    edge_kind: EdgeKind::Calls,
                    depth: 1,
                    call_lines: vec![4, 11],
                },
                GraphNeighbor {
                    symbol_id: SymbolId(4),
                    name: "caller_b".to_string(),
                    qualified_name: "app::caller_b".to_string(),
                    kind: SymbolKind::Function,
                    file_path: "src/b.rs".to_string(),
                    start_line: 0,
                    end_line: 40,
                    edge_kind: EdgeKind::Calls,
                    depth: 1,
                    call_lines: vec![1, 2, 3, 4, 5, 6, 7],
                },
            ],
            outgoing: Vec::new(),
            total_incoming: 2,
            total_outgoing: 0,
            from_cache: false,
            lsp_note: None,
        };

        let formatted = format_inspect_result(
            &res,
            GraphDirection::Incoming,
            Path::new("/nonexistent"),
            false,
        );
        assert_eq!(
            formatted,
            concat!(
                "[sym:7] app::target (function) src/app.rs:10-15 [lsp]\n",
                "Incoming (2/2):\n",
                "  [sym:3] src/a.rs:1-21 (calls, d1, at L5,L12) app::caller_a\n",
                "  [sym:4] src/b.rs:1-41 (calls, d1, at L2,L3,L4,L5,L6,+2) app::caller_b"
            )
        );
    }

    #[test]
    fn format_inspect_result_inlines_target_and_call_site_snippets() {
        let dir = std::env::temp_dir().join(format!("setu_tools_inspect_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let mut target_src = String::new();
        for i in 1..=20 {
            target_src.push_str(&format!("fn line_{i}() {{}}\n"));
        }
        std::fs::write(dir.join("src/app.rs"), target_src).unwrap();
        std::fs::write(
            dir.join("src/caller.rs"),
            "fn a() {\n  target();\n  let x = target();\n}\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/callee.rs"), "fn helper() {\n  // body\n}\n").unwrap();

        let res = InspectResult {
            target: Symbol {
                id: SymbolId(7),
                file_id: FileId(1),
                name: "target".to_string(),
                qualified_name: "app::target".to_string(),
                kind: SymbolKind::Function,
                start_line: 0,
                end_line: 19,
                start_byte: 0,
                end_byte: 100,
                signature: "fn target()".to_string(),
                docstring: String::new(),
                is_test: false,
                is_public: true,
            },
            target_file_path: "src/app.rs".to_string(),
            incoming: vec![GraphNeighbor {
                symbol_id: SymbolId(3),
                name: "a".to_string(),
                qualified_name: "caller::a".to_string(),
                kind: SymbolKind::Function,
                file_path: "src/caller.rs".to_string(),
                start_line: 0,
                end_line: 3,
                edge_kind: EdgeKind::Calls,
                depth: 1,
                call_lines: vec![1, 2],
            }],
            outgoing: vec![GraphNeighbor {
                symbol_id: SymbolId(9),
                name: "helper".to_string(),
                qualified_name: "callee::helper".to_string(),
                kind: SymbolKind::Function,
                file_path: "src/callee.rs".to_string(),
                start_line: 0,
                end_line: 2,
                edge_kind: EdgeKind::Calls,
                depth: 1,
                call_lines: vec![],
            }],
            total_incoming: 1,
            total_outgoing: 1,
            from_cache: true,
            lsp_note: None,
        };

        let formatted = format_inspect_result(&res, GraphDirection::Both, &dir, true);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(formatted.contains("   1 | fn line_1() {}"));
        assert!(formatted.contains("  ... (+5 more lines)"));
        assert!(formatted.contains("    L2 | target();"));
        assert!(formatted.contains("    L3 | let x = target();"));
        assert!(formatted.contains("    L1 | fn helper() {"));
    }

    #[test]
    fn query_looks_like_anchor_classifies_queries() {
        assert!(!query_looks_like_anchor("max_count"));
        assert!(!query_looks_like_anchor("std::io::Read"));
        assert!(query_looks_like_anchor("/api/v1/users"));
        assert!(query_looks_like_anchor("connection refused"));
        assert!(query_looks_like_anchor("\"timeout\""));
        assert!(query_looks_like_anchor("rustfmt.toml"));
    }

    #[test]
    fn should_run_anchors_in_auto_respects_exact_and_prefix_hits() {
        let hit = |tier| SymbolHit {
            symbol_id: SymbolId(1),
            name: "foo".to_string(),
            qualified_name: "m::foo".to_string(),
            kind: SymbolKind::Function,
            file_path: "src/lib.rs".to_string(),
            start_line: 0,
            end_line: 1,
            signature: "fn foo()".to_string(),
            is_test: false,
            score: 100.0,
            match_tier: tier,
        };
        assert!(!should_run_anchors_in_auto("foo", &[hit(MatchTier::Exact)]));
        assert!(!should_run_anchors_in_auto(
            "foo",
            &[hit(MatchTier::Prefix)]
        ));
        assert!(should_run_anchors_in_auto(
            "foo",
            &[hit(MatchTier::FullText)]
        ));
        assert!(should_run_anchors_in_auto("foo", &[]));
        assert!(should_run_anchors_in_auto(
            "foo bar",
            &[hit(MatchTier::Exact)]
        ));
    }

    #[test]
    fn parse_search_queries_validates_single_batch_and_errors() {
        assert_eq!(
            parse_search_queries(&json!({ "query": "foo" })).unwrap(),
            vec!["foo"]
        );
        assert_eq!(
            parse_search_queries(&json!({ "queries": ["a", " b "] })).unwrap(),
            vec!["a", "b"]
        );
        assert!(parse_search_queries(&json!({})).is_err());
        assert!(parse_search_queries(&json!({ "query": "   " })).is_err());
        assert!(parse_search_queries(&json!({ "queries": [] })).is_err());
        assert!(parse_search_queries(&json!({ "queries": ["ok", ""] })).is_err());
        assert!(parse_search_queries(&json!({ "queries": "not-array" })).is_err());
        let too_many: Vec<String> = (0..9).map(|i| format!("q{i}")).collect();
        assert!(parse_search_queries(&json!({ "queries": too_many })).is_err());
    }
}
