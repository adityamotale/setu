//! Compact MCP tool schemas, argument validation, and token-efficient plain-text formatting.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::graph::resolve::SymbolTarget;
use crate::graph::{GraphDirection, GraphEngine, GraphNeighbor, InspectRequest, InspectResult};
use crate::io::detect_language;
use crate::lsp::LspPool;
use crate::mcp::snippets::{
    format_anchor_window, format_merged_windows, format_symbol_snippet, read_line_range,
};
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

const SYMBOL_SNIPPET_TOP_N: usize = 2;
const SYMBOL_SNIPPET_MAX_LINES: usize = 12;
const ANCHOR_SNIPPET_TOP_N: usize = 2;
const ANCHOR_SNIPPET_RADIUS: u32 = 2;
const ANCHOR_AUTO_MIN_SCORE: f32 = 40.0;
const BATCH_MAX_QUERIES: usize = 8;
const BATCH_LIMIT_CAP: usize = 4;
const BATCH_SYMBOL_SNIPPET_TOP_N: usize = 1;
const BATCH_SYMBOL_SNIPPET_MAX_LINES: usize = 10;
const BATCH_ANCHOR_SNIPPET_TOP_N: usize = 1;
const INSPECT_BATCH_MAX_ITEMS: usize = 8;
const INSPECT_TARGET_MAX_LINES: usize = 25;
const INSPECT_CALLSITE_DEFAULT_CONTEXT: u32 = 2;
const INSPECT_CALLSITE_MAX_CONTEXT: u32 = 5;
const INSPECT_CALLSITE_TOTAL_LINE_CAP: usize = 120;
const DEFAULT_SEARCH_LIMIT: usize = 8;
const APPLY_EDITS_MAX_ITEMS: usize = 64;
const DIAGNOSTICS_SETTLE_TIMEOUT: Duration = Duration::from_millis(1_800);
const DIAGNOSTICS_MAX_ENTRIES: usize = 20;

/// Returns compact MCP `tools/list` schema definitions for all 4 Setu tools.
pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_repo_map",
            "description": "Ranked AST repo map with 1-based lines.",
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
            "description": "AST symbol & anchor search (UI, routes, config, errors, docs) with 1-based snippets. Batch via `queries=[...]`.",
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
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 8 },
                    "include_code": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "inspect_symbol",
            "description": "Call-graph/call-sites: verbatim windows (single) or compact summary (batch symbol_ids/queries).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol_id": { "type": "integer" },
                    "symbol_ids": { "type": "array", "items": { "type": "integer" }, "minItems": 1, "maxItems": 8 },
                    "name": { "type": "string" },
                    "query": { "type": "string" },
                    "queries": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 8 },
                    "file_path": { "type": "string" },
                    "direction": { "type": "string", "enum": ["both", "incoming", "outgoing"], "default": "both" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 2, "default": 1 },
                    "max_edges": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "context_lines": { "type": "integer", "minimum": 0, "maximum": 5 },
                    "force_refresh": { "type": "boolean", "default": false },
                    "include_code": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "apply_edits",
            "description": "Atomic multi-file exact-match edits with re-index & LSP diagnostics.",
            "inputSchema": {
                "type": "object",
                "required": ["edits"],
                "properties": {
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 64,
                        "items": {
                            "type": "object",
                            "required": ["file", "old_str", "new_str"],
                            "properties": {
                                "file": { "type": "string" },
                                "old_str": { "type": "string" },
                                "new_str": { "type": "string" },
                                "replace_all": { "type": "boolean", "default": false }
                            }
                        }
                    },
                    "check_diagnostics": { "type": "boolean", "default": true }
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
    targets: Vec<SymbolTarget<'a>>,
    is_batch: bool,
    direction: GraphDirection,
    depth: u8,
    max_edges: usize,
    context_lines: u32,
    force_refresh: bool,
    include_code: bool,
}

fn parse_inspect_args(args: &Value) -> Result<ParsedInspectArgs<'_>, String> {
    let file_path = optional_str(args, "file_path")?;

    let (targets, is_batch) = if let Some(val) = args.get("symbol_ids")
        && !val.is_null()
    {
        let arr = val
            .as_array()
            .ok_or_else(|| "parameter 'symbol_ids' must be an array of integers".to_string())?;
        if arr.is_empty() || arr.len() > INSPECT_BATCH_MAX_ITEMS {
            return Err(format!(
                "parameter 'symbol_ids' must contain 1 to {INSPECT_BATCH_MAX_ITEMS} items"
            ));
        }
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let id = item
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| "parameter 'symbol_ids' items must be u32 integers".to_string())?;
            out.push(SymbolTarget::ById(SymbolId(id)));
        }
        (out, true)
    } else if let Some(val) = args.get("queries")
        && !val.is_null()
    {
        let arr = val
            .as_array()
            .ok_or_else(|| "parameter 'queries' must be an array of strings".to_string())?;
        if arr.is_empty() || arr.len() > INSPECT_BATCH_MAX_ITEMS {
            return Err(format!(
                "parameter 'queries' must contain 1 to {INSPECT_BATCH_MAX_ITEMS} items"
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
            out.push(SymbolTarget::ByName {
                name: trimmed,
                file_path,
            });
        }
        (out, true)
    } else if let Some(id) = optional_u32(args, "symbol_id")? {
        (vec![SymbolTarget::ById(SymbolId(id))], false)
    } else if let Some(raw_name) = optional_str(args, "name")?.or(optional_str(args, "query")?) {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() {
            return Err(
                "invalid input: provide symbol_id/symbol_ids or non-empty name/query/queries"
                    .to_string(),
            );
        }
        (
            vec![SymbolTarget::ByName {
                name: trimmed,
                file_path,
            }],
            false,
        )
    } else {
        return Err(
            "invalid input: provide symbol_id/symbol_ids or non-empty name/query/queries"
                .to_string(),
        );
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

    let default_ctx = if is_batch || !include_code {
        0
    } else {
        INSPECT_CALLSITE_DEFAULT_CONTEXT
    };
    let context_lines = match optional_u32(args, "context_lines")? {
        Some(v) => v.min(INSPECT_CALLSITE_MAX_CONTEXT),
        None => default_ctx,
    };

    Ok(ParsedInspectArgs {
        targets,
        is_batch,
        direction,
        depth,
        max_edges,
        context_lines,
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

fn read_single_verbatim_line(root: &Path, rel_path: &str, line_idx: u32) -> Option<String> {
    let lines = read_line_range(root, rel_path, line_idx, line_idx, 1)?;
    let (_, text) = lines.into_iter().next()?;
    Some(text)
}

struct EdgeSectionOpts<'a> {
    label: &'a str,
    repo_root: &'a Path,
    target_file_path: &'a str,
    is_incoming: bool,
    include_code: bool,
    context_lines: u32,
}

fn format_edge_section(
    out: &mut String,
    neighbors: &[GraphNeighbor],
    total: usize,
    opts: &EdgeSectionOpts<'_>,
    remaining_callsite_lines: &mut usize,
) {
    out.push_str(&format!("\n{} ({}/{total}):", opts.label, neighbors.len()));
    if neighbors.is_empty() {
        out.push_str("\n  (none)");
        return;
    }

    if !opts.include_code || opts.context_lines == 0 {
        for n in neighbors {
            out.push('\n');
            out.push_str(&format_neighbor_line(n));
        }
        return;
    }

    // Emit metadata lines and merged verbatim windows grouped by call-site file so overlapping
    // windows from adjacent edges in the same file are never printed twice.
    let mut file_order: Vec<&str> = Vec::new();
    let mut file_lines: std::collections::HashMap<&str, Vec<u32>> =
        std::collections::HashMap::new();

    for n in neighbors {
        out.push('\n');
        out.push_str(&format_neighbor_line(n));
        if n.depth != 1 {
            continue;
        }
        if !n.call_lines.is_empty() {
            let cs_file = if opts.is_incoming {
                n.file_path.as_str()
            } else {
                opts.target_file_path
            };
            if !file_lines.contains_key(cs_file) {
                file_order.push(cs_file);
            }
            file_lines
                .entry(cs_file)
                .or_default()
                .extend_from_slice(&n.call_lines);
        } else if *remaining_callsite_lines > 0
            && let Some(def_src) =
                read_single_verbatim_line(opts.repo_root, &n.file_path, n.start_line)
        {
            out.push_str(&format!("\n  {}|{def_src}", n.start_line.saturating_add(1)));
            *remaining_callsite_lines = remaining_callsite_lines.saturating_sub(1);
        }
    }

    for cs_file in file_order {
        let Some(lines) = file_lines.get(cs_file) else {
            continue;
        };
        if *remaining_callsite_lines == 0 {
            out.push_str("\n  ... (call-site line cap reached; metadata only above)");
            break;
        }
        if let Some((window, emitted)) = format_merged_windows(
            opts.repo_root,
            cs_file,
            lines,
            opts.context_lines,
            *remaining_callsite_lines,
        ) {
            out.push_str(&format!("\n  -- {cs_file} --\n{window}"));
            *remaining_callsite_lines = remaining_callsite_lines.saturating_sub(emitted);
        }
    }
}

/// Formats an `InspectResult` with 1-based line numbers and optional verbatim edit-ready snippets.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn format_inspect_result(
    res: &InspectResult,
    direction: GraphDirection,
    repo_root: &Path,
    include_code: bool,
) -> String {
    let ctx = if include_code {
        INSPECT_CALLSITE_DEFAULT_CONTEXT
    } else {
        0
    };
    format_inspect_result_with_context(res, direction, repo_root, include_code, ctx)
}

/// Formats an `InspectResult` with explicit `context_lines` (`0` for compact metadata-only edges).
pub(crate) fn format_inspect_result_with_context(
    res: &InspectResult,
    direction: GraphDirection,
    repo_root: &Path,
    include_code: bool,
    context_lines: u32,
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
        && context_lines > 0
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

    let mut remaining_callsite_lines = INSPECT_CALLSITE_TOTAL_LINE_CAP;

    if matches!(direction, GraphDirection::Both | GraphDirection::Incoming) {
        let opts = EdgeSectionOpts {
            label: "Incoming",
            repo_root,
            target_file_path: &res.target_file_path,
            is_incoming: true,
            include_code,
            context_lines,
        };
        format_edge_section(
            &mut out,
            &res.incoming,
            res.total_incoming,
            &opts,
            &mut remaining_callsite_lines,
        );
    }

    if matches!(direction, GraphDirection::Both | GraphDirection::Outgoing) {
        let opts = EdgeSectionOpts {
            label: "Outgoing",
            repo_root,
            target_file_path: &res.target_file_path,
            is_incoming: false,
            include_code,
            context_lines,
        };
        format_edge_section(
            &mut out,
            &res.outgoing,
            res.total_outgoing,
            &opts,
            &mut remaining_callsite_lines,
        );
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
        "apply_edits" => handle_apply_edits(workspace, graph, lsp, args),
        other => tool_err(format!(
            "unknown tool '{other}'; available tools: get_repo_map, search, inspect_symbol, apply_edits"
        )),
    }
}

struct ParsedEditItem<'a> {
    file: &'a str,
    old_str: &'a str,
    new_str: &'a str,
    replace_all: bool,
}

struct EditFileBuffer {
    rel_path: String,
    abs_path: PathBuf,
    original: String,
    current: String,
    added_lines: usize,
    removed_lines: usize,
}

fn parse_apply_edits_args(args: &Value) -> Result<(Vec<ParsedEditItem<'_>>, bool), String> {
    let arr = args
        .get("edits")
        .and_then(Value::as_array)
        .ok_or_else(|| "parameter 'edits' must be a non-empty array".to_string())?;
    if arr.is_empty() {
        return Err("parameter 'edits' must be non-empty".to_string());
    }
    if arr.len() > APPLY_EDITS_MAX_ITEMS {
        return Err(format!(
            "parameter 'edits' exceeds maximum of {APPLY_EDITS_MAX_ITEMS} items"
        ));
    }

    let check_diagnostics = optional_bool(args, "check_diagnostics", true)?;
    let mut items = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("edit #{idx}: must be an object"))?;
        let file = obj
            .get("file")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("edit #{idx}: missing string parameter 'file'"))?;
        if file.trim().is_empty() {
            return Err(format!("edit #{idx}: parameter 'file' must be non-empty"));
        }
        let old_str = obj
            .get("old_str")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("edit #{idx} ({file}): missing string parameter 'old_str'"))?;
        if old_str.is_empty() {
            return Err(format!("edit #{idx} ({file}): 'old_str' must be non-empty"));
        }
        let new_str = obj
            .get("new_str")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("edit #{idx} ({file}): missing string parameter 'new_str'"))?;
        let replace_all = match obj.get("replace_all") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => {
                return Err(format!(
                    "edit #{idx} ({file}): 'replace_all' must be a boolean"
                ));
            }
        };
        items.push(ParsedEditItem {
            file,
            old_str,
            new_str,
            replace_all,
        });
    }
    Ok((items, check_diagnostics))
}

fn resolve_edit_path(
    repo_root: &Path,
    canon_root: &Path,
    raw_file: &str,
) -> Result<(PathBuf, String), String> {
    let candidate = Path::new(raw_file);
    for comp in candidate.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(format!("path escapes repo root: '{raw_file}'"));
        }
    }

    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        repo_root.join(candidate)
    };

    let canon = std::fs::canonicalize(&joined)
        .map_err(|err| format!("file not accessible '{raw_file}': {err}"))?;
    if !canon.starts_with(canon_root) {
        return Err(format!("path escapes repo root: '{raw_file}'"));
    }
    if !canon.is_file() {
        return Err(format!("path is not a regular file: '{raw_file}'"));
    }
    let rel = canon
        .strip_prefix(canon_root)
        .map_err(|_| format!("path escapes repo root: '{raw_file}'"))?
        .to_string_lossy()
        .replace('\\', "/");
    Ok((canon, rel))
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

fn atomic_write_file(abs_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = abs_path
        .parent()
        .ok_or_else(|| std::io::Error::other("target file has no parent directory"))?;
    let file_name = abs_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("edit");
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{file_name}.setu.{pid}.{nanos}.tmp"));
    let orig_perms = std::fs::metadata(abs_path).ok().map(|m| m.permissions());

    let write_res = (|| -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp_path)?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
        if let Some(perms) = orig_perms {
            let _ = std::fs::set_permissions(&tmp_path, perms);
        }
        std::fs::rename(&tmp_path, abs_path)
    })();

    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    write_res
}

fn handle_apply_edits(
    workspace: &mut WorkspaceIndex,
    graph: &mut GraphEngine,
    lsp: &mut LspPool,
    args: &Value,
) -> Value {
    let (edits, check_diagnostics) = match parse_apply_edits_args(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };

    let repo_root = workspace.repo_root().to_path_buf();
    let canon_root = match std::fs::canonicalize(&repo_root) {
        Ok(p) => p,
        Err(err) => return tool_err(format!("failed to canonicalize repo root: {err}")),
    };

    // Phase 1: strict all-or-nothing validation in memory (zero disk writes).
    let mut buffers: std::collections::HashMap<PathBuf, EditFileBuffer> =
        std::collections::HashMap::new();
    let mut file_order: Vec<PathBuf> = Vec::new();
    let edit_count = edits.len();

    for (idx, edit) in edits.iter().enumerate() {
        let (canon_path, rel_path) = match resolve_edit_path(&repo_root, &canon_root, edit.file) {
            Ok(v) => v,
            Err(msg) => return tool_err(format!("edit #{idx} ({}): {msg}", edit.file)),
        };

        if !buffers.contains_key(&canon_path) {
            let bytes = match std::fs::read(&canon_path) {
                Ok(b) => b,
                Err(err) => {
                    return tool_err(format!(
                        "edit #{idx} ({rel_path}): failed to read file: {err}"
                    ));
                }
            };
            let text = match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => {
                    return tool_err(format!("edit #{idx} ({rel_path}): file is not valid UTF-8"));
                }
            };
            file_order.push(canon_path.clone());
            buffers.insert(
                canon_path.clone(),
                EditFileBuffer {
                    rel_path: rel_path.clone(),
                    abs_path: canon_path.clone(),
                    original: text.clone(),
                    current: text,
                    added_lines: 0,
                    removed_lines: 0,
                },
            );
        }

        let Some(buf) = buffers.get_mut(&canon_path) else {
            return tool_err(format!("edit #{idx} ({rel_path}): internal buffer error"));
        };

        let match_count = buf.current.matches(edit.old_str).count();
        if match_count == 0 {
            return tool_err(format!("edit #{idx} ({rel_path}): no match found"));
        }
        if !edit.replace_all && match_count > 1 {
            return tool_err(format!(
                "edit #{idx} ({rel_path}): matched {match_count} times; provide more context or set replace_all: true"
            ));
        }

        let old_lines = count_lines(edit.old_str);
        let new_lines = count_lines(edit.new_str);
        let applied_times = if edit.replace_all { match_count } else { 1 };
        buf.current = if edit.replace_all {
            buf.current.replace(edit.old_str, edit.new_str)
        } else {
            buf.current.replacen(edit.old_str, edit.new_str, 1)
        };
        buf.removed_lines = buf
            .removed_lines
            .saturating_add(old_lines.saturating_mul(applied_times));
        buf.added_lines = buf
            .added_lines
            .saturating_add(new_lines.saturating_mul(applied_times));
    }

    // Phase 2: commit modified files atomically with rollback on mid-batch I/O error.
    let mut committed: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();
    let mut modified_rel_paths: Vec<String> = Vec::new();
    let mut lsp_targets: Vec<(crate::types::Language, PathBuf)> = Vec::new();
    let mut skipped_non_code: Vec<String> = Vec::new();

    for path in &file_order {
        let Some(buf) = buffers.get(path) else {
            continue;
        };
        if buf.current != buf.original {
            if let Err(err) = atomic_write_file(&buf.abs_path, buf.current.as_bytes()) {
                for (prev_path, prev_bytes) in committed.into_iter().rev() {
                    let _ = atomic_write_file(&prev_path, &prev_bytes);
                }
                return tool_err(format!(
                    "failed writing '{}' (all edits rolled back): {err}",
                    buf.rel_path
                ));
            }
            committed.push((buf.abs_path.clone(), buf.original.as_bytes().to_vec()));
            modified_rel_paths.push(buf.rel_path.clone());
        }
        summaries.push(format!(
            "{} (+{}/-{})",
            buf.rel_path, buf.added_lines, buf.removed_lines
        ));
        if check_diagnostics {
            let lang = detect_language(&buf.abs_path);
            if lang != crate::types::Language::Unknown {
                lsp_targets.push((lang, buf.abs_path.clone()));
            } else {
                skipped_non_code.push(buf.rel_path.clone());
            }
        }
    }

    // Phase 3: immediate workspace re-index + stale graph invalidation.
    if !modified_rel_paths.is_empty() {
        match workspace.reindex_files(&modified_rel_paths) {
            Ok(old_ids) => {
                if !old_ids.is_empty() {
                    graph.invalidate_symbols(&old_ids);
                }
                graph.clear_session_cache();
            }
            Err(err) => {
                eprintln!("apply_edits reindex error: {err}");
            }
        }
    }

    let mut out = format!(
        "Applied {edit_count} edits across {} files: {}",
        file_order.len(),
        summaries.join(", ")
    );

    // Phase 4: warm-LSP diagnostics (never fails or rolls back an already-written edit).
    if check_diagnostics {
        let mut errors = 0usize;
        let mut warnings = 0usize;
        let mut lines: Vec<String> = Vec::new();
        let mut skipped_notes: Vec<String> = Vec::new();

        if !lsp_targets.is_empty() {
            let file_diags = lsp.sync_and_diagnostics(&lsp_targets, DIAGNOSTICS_SETTLE_TIMEOUT);
            for fd in file_diags {
                let rel = fd
                    .file
                    .strip_prefix(&canon_root)
                    .or_else(|_| fd.file.strip_prefix(&repo_root))
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| fd.file.to_string_lossy().into_owned());
                if let Some(reason) = fd.skipped_reason {
                    skipped_notes.push(reason);
                    continue;
                }
                for d in fd.diagnostics {
                    let sev = if d.severity == 1 {
                        errors = errors.saturating_add(1);
                        "error"
                    } else {
                        warnings = warnings.saturating_add(1);
                        "warn"
                    };
                    if lines.len() < DIAGNOSTICS_MAX_ENTRIES {
                        lines.push(format!(
                            "{}:{}:{} [{sev}] {}",
                            rel,
                            d.line.saturating_add(1),
                            d.col.saturating_add(1),
                            d.message
                        ));
                    }
                }
            }
        }

        if errors > 0 || warnings > 0 {
            out.push_str(&format!(
                "\nDiagnostics: {errors} errors, {warnings} warnings"
            ));
            for line in lines {
                out.push('\n');
                out.push_str(&line);
            }
            let total = errors + warnings;
            if total > DIAGNOSTICS_MAX_ENTRIES {
                out.push_str(&format!(
                    "\n... (+{} more diagnostics)",
                    total - DIAGNOSTICS_MAX_ENTRIES
                ));
            }
        } else if !skipped_notes.is_empty() && lsp_targets.len() == skipped_notes.len() {
            out.push_str(&format!("\nDiagnostics: skipped ({})", skipped_notes[0]));
        } else if !skipped_non_code.is_empty() && lsp_targets.is_empty() {
            out.push_str("\nDiagnostics: skipped (non-code file)");
        } else {
            out.push_str("\nDiagnostics: 0 errors, 0 warnings");
        }
    }

    tool_ok(out)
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

    let repo_root = workspace.repo_root().to_path_buf();

    if !parsed.is_batch {
        let target = parsed.targets[0];
        let req = InspectRequest {
            target,
            direction: parsed.direction,
            depth: parsed.depth,
            max_edges: parsed.max_edges,
            force_refresh: parsed.force_refresh,
        };
        return match workspace.inspect_symbol(graph, lsp, &req) {
            Ok(res) => tool_ok(format_inspect_result_with_context(
                &res,
                parsed.direction,
                &repo_root,
                parsed.include_code,
                parsed.context_lines,
            )),
            Err(err) => tool_err(err.to_string()),
        };
    }

    let mut sections = Vec::with_capacity(parsed.targets.len());
    for (idx, target) in parsed.targets.iter().copied().enumerate() {
        let req = InspectRequest {
            target,
            direction: parsed.direction,
            depth: parsed.depth,
            max_edges: parsed.max_edges,
            force_refresh: parsed.force_refresh,
        };
        let n = idx + 1;
        match workspace.inspect_symbol(graph, lsp, &req) {
            Ok(res) => {
                let header = format!(
                    "=== [{n}] {} ({}:{}-{}) ===",
                    res.target.qualified_name,
                    res.target_file_path,
                    res.target.start_line.saturating_add(1),
                    res.target.end_line.saturating_add(1),
                );
                let body = format_inspect_result_with_context(
                    &res,
                    parsed.direction,
                    &repo_root,
                    parsed.include_code,
                    parsed.context_lines,
                );
                sections.push(format!("{header}\n{body}"));
            }
            Err(err) => {
                let label = match target {
                    SymbolTarget::ById(id) => format!("sym:{}", id.0),
                    SymbolTarget::ByName { name, .. } => name.to_string(),
                };
                sections.push(format!("=== [{n}] {label} (error) ===\n{err}"));
            }
        }
    }
    tool_ok(sections.join("\n\n"))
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
    let limit = match optional_usize(args, "limit", DEFAULT_SEARCH_LIMIT) {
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
    fn tool_definitions_exposes_four_compact_tools() {
        let defs = tool_definitions();
        let arr = defs.as_array().unwrap();
        assert_eq!(arr.len(), 4);
        let names: Vec<&str> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec!["get_repo_map", "search", "inspect_symbol", "apply_edits"]
        );
        let compact = serde_json::to_string(&defs).unwrap();
        assert!(
            compact.len() < 2_400,
            "tools/list exceeded 2400B budget: {} bytes",
            compact.len()
        );
    }

    #[test]
    fn apply_edits_atomic_success_and_instant_reindex() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = std::env::temp_dir().join(format!("setu_apply_ok_repo_{nanos}"));
        let db = std::env::temp_dir().join(format!("setu_apply_ok_db_{nanos}"));
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(&db).unwrap();
        std::fs::write(
            repo.join("src/a.rs"),
            "pub fn obsolete_zzz() -> u32 { 1 }\n",
        )
        .unwrap();
        std::fs::write(
            repo.join("src/b.rs"),
            "pub fn caller_b() -> u32 { obsolete_zzz() }\n",
        )
        .unwrap();

        let mut ws = WorkspaceIndex::open(&repo, &db).unwrap();
        ws.sync().unwrap();
        let mut graph = GraphEngine::new(repo.clone());
        let mut lsp = LspPool::new(repo.clone(), crate::lsp::LspPoolConfig::default());

        let resp = call_tool(
            &mut ws,
            &mut graph,
            &mut lsp,
            "apply_edits",
            &json!({
                "edits": [
                    {
                        "file": "src/a.rs",
                        "old_str": "obsolete_zzz",
                        "new_str": "fresh_qqq"
                    },
                    {
                        "file": "src/b.rs",
                        "old_str": "obsolete_zzz",
                        "new_str": "fresh_qqq"
                    }
                ],
                "check_diagnostics": false
            }),
        );
        assert_eq!(resp["isError"], false);
        let text = resp["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("Applied 2 edits across 2 files:"));

        assert!(
            std::fs::read_to_string(repo.join("src/a.rs"))
                .unwrap()
                .contains("fresh_qqq")
        );
        assert!(
            std::fs::read_to_string(repo.join("src/b.rs"))
                .unwrap()
                .contains("fresh_qqq")
        );

        let hits = ws
            .search_symbols(&SymbolSearchQuery {
                query: "fresh_qqq",
                limit: 5,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        let old_hits = ws
            .search_symbols(&SymbolSearchQuery {
                query: "obsolete_zzz",
                limit: 5,
                kind: None,
                language: None,
                path_prefix: None,
                include_tests: true,
            })
            .unwrap();
        assert!(old_hits.is_empty());

        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&db);
    }

    #[test]
    fn apply_edits_rolls_back_all_on_validation_failure() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = std::env::temp_dir().join(format!("setu_apply_fail_repo_{nanos}"));
        let db = std::env::temp_dir().join(format!("setu_apply_fail_db_{nanos}"));
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(&db).unwrap();
        let orig_a = "pub fn keep_me() -> u32 { 1 }\n";
        let orig_b = "fn dup() {}\nfn dup() {}\n";
        std::fs::write(repo.join("src/a.rs"), orig_a).unwrap();
        std::fs::write(repo.join("src/b.rs"), orig_b).unwrap();

        let mut ws = WorkspaceIndex::open(&repo, &db).unwrap();
        ws.sync().unwrap();
        let mut graph = GraphEngine::new(repo.clone());
        let mut lsp = LspPool::new(repo.clone(), crate::lsp::LspPoolConfig::default());

        // Ambiguous match in file 2 must leave file 1 untouched.
        let ambig = call_tool(
            &mut ws,
            &mut graph,
            &mut lsp,
            "apply_edits",
            &json!({
                "edits": [
                    { "file": "src/a.rs", "old_str": "keep_me", "new_str": "changed" },
                    { "file": "src/b.rs", "old_str": "dup", "new_str": "uniq" }
                ],
                "check_diagnostics": false
            }),
        );
        assert_eq!(ambig["isError"], true);
        assert!(
            ambig["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("matched 2 times")
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src/a.rs")).unwrap(),
            orig_a
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("src/b.rs")).unwrap(),
            orig_b
        );

        // Path traversal rejected.
        let trav = call_tool(
            &mut ws,
            &mut graph,
            &mut lsp,
            "apply_edits",
            &json!({
                "edits": [
                    { "file": "../outside.rs", "old_str": "a", "new_str": "b" }
                ],
                "check_diagnostics": false
            }),
        );
        assert_eq!(trav["isError"], true);
        assert!(
            trav["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("escapes repo root")
        );

        // Empty old_str rejected.
        let empty = call_tool(
            &mut ws,
            &mut graph,
            &mut lsp,
            "apply_edits",
            &json!({
                "edits": [
                    { "file": "src/a.rs", "old_str": "", "new_str": "x" }
                ],
                "check_diagnostics": false
            }),
        );
        assert_eq!(empty["isError"], true);

        // replace_all: true succeeds.
        let rep_all = call_tool(
            &mut ws,
            &mut graph,
            &mut lsp,
            "apply_edits",
            &json!({
                "edits": [
                    { "file": "src/b.rs", "old_str": "dup", "new_str": "uniq", "replace_all": true }
                ],
                "check_diagnostics": false
            }),
        );
        assert_eq!(rep_all["isError"], false);
        assert_eq!(
            std::fs::read_to_string(repo.join("src/b.rs")).unwrap(),
            "fn uniq() {}\nfn uniq() {}\n"
        );

        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&db);
    }

    #[test]
    fn parse_inspect_args_validates_target_and_direction() {
        assert!(parse_inspect_args(&json!({})).is_err());
        assert!(parse_inspect_args(&json!({ "name": "   " })).is_err());
        assert!(parse_inspect_args(&json!({ "name": "foo", "direction": "sideways" })).is_err());
        assert!(parse_inspect_args(&json!({ "symbol_ids": [] })).is_err());
        assert!(parse_inspect_args(&json!({ "queries": [] })).is_err());
        let too_many_ids: Vec<u32> = (0..9).collect();
        assert!(parse_inspect_args(&json!({ "symbol_ids": too_many_ids })).is_err());
        let too_many_q: Vec<String> = (0..9).map(|i| format!("q{i}")).collect();
        assert!(parse_inspect_args(&json!({ "queries": too_many_q })).is_err());

        let by_id_json = json!({
            "symbol_id": 42,
            "direction": "incoming",
            "depth": 2,
            "max_edges": 5,
            "force_refresh": true
        });
        let by_id = parse_inspect_args(&by_id_json).unwrap();
        assert!(!by_id.is_batch);
        assert_eq!(by_id.targets, vec![SymbolTarget::ById(SymbolId(42))]);
        assert_eq!(by_id.direction, GraphDirection::Incoming);
        assert_eq!(by_id.depth, 2);
        assert_eq!(by_id.max_edges, 5);
        assert_eq!(by_id.context_lines, INSPECT_CALLSITE_DEFAULT_CONTEXT);
        assert!(by_id.force_refresh);

        let by_query_json = json!({
            "query": "TurboStore",
            "file_path": "src/store/turbo.rs",
            "context_lines": 99
        });
        let by_query = parse_inspect_args(&by_query_json).unwrap();
        assert!(!by_query.is_batch);
        assert_eq!(
            by_query.targets,
            vec![SymbolTarget::ByName {
                name: "TurboStore",
                file_path: Some("src/store/turbo.rs")
            }]
        );
        assert_eq!(by_query.context_lines, INSPECT_CALLSITE_MAX_CONTEXT);

        let batch_ids_json = json!({ "symbol_ids": [1, 2] });
        let batch_ids = parse_inspect_args(&batch_ids_json).unwrap();
        assert!(batch_ids.is_batch);
        assert_eq!(batch_ids.context_lines, 0);
        assert_eq!(
            batch_ids.targets,
            vec![
                SymbolTarget::ById(SymbolId(1)),
                SymbolTarget::ById(SymbolId(2)),
            ]
        );

        let batch_q_json = json!({ "queries": ["foo", "bar"], "context_lines": 1 });
        let batch_q = parse_inspect_args(&batch_q_json).unwrap();
        assert!(batch_q.is_batch);
        assert_eq!(batch_q.context_lines, 1);

        let by_name_json = json!({
            "name": "TurboStore",
            "file_path": "src/store/turbo.rs"
        });
        let by_name = parse_inspect_args(&by_name_json).unwrap();
        assert_eq!(
            by_name.targets,
            vec![SymbolTarget::ByName {
                name: "TurboStore",
                file_path: Some("src/store/turbo.rs")
            }]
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
        for i in 1..=30 {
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
                end_line: 29,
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
        let compact = format_inspect_result_with_context(&res, GraphDirection::Both, &dir, true, 0);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(formatted.contains("1|fn line_1() {}"));
        assert!(formatted.contains("... (+5 more lines)"));
        // Verbatim leading indentation preserved on call-site windows (not trimmed).
        assert!(formatted.contains("2|  target();"));
        assert!(formatted.contains("3|  let x = target();"));
        assert_eq!(formatted.matches("2|  target();").count(), 1);
        assert!(formatted.contains("  1|fn helper() {"));
        // Compact batch default omits multi-line bodies.
        assert!(!compact.contains("1|fn line_1() {}"));
        assert!(!compact.contains("2|  target();"));
        assert!(compact.contains("src/caller.rs:1-4 (calls, d1, at L2,L3) caller::a"));
    }

    #[test]
    fn format_inspect_result_caps_total_callsite_lines() {
        let dir = std::env::temp_dir().join(format!("setu_tools_cap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let big = (0..260)
            .map(|i| format!("    call_{i}();\n"))
            .collect::<String>();
        std::fs::write(dir.join("src/a.rs"), &big).unwrap();
        std::fs::write(dir.join("src/b.rs"), &big).unwrap();

        let res = InspectResult {
            target: Symbol {
                id: SymbolId(1),
                file_id: FileId(1),
                name: "t".to_string(),
                qualified_name: "t".to_string(),
                kind: SymbolKind::Function,
                start_line: 0,
                end_line: 0,
                start_byte: 0,
                end_byte: 1,
                signature: "fn t()".to_string(),
                docstring: String::new(),
                is_test: false,
                is_public: true,
            },
            target_file_path: "src/a.rs".to_string(),
            incoming: vec![
                GraphNeighbor {
                    symbol_id: SymbolId(2),
                    name: "fa".to_string(),
                    qualified_name: "fa".to_string(),
                    kind: SymbolKind::Function,
                    file_path: "src/a.rs".to_string(),
                    start_line: 0,
                    end_line: 199,
                    edge_kind: EdgeKind::Calls,
                    depth: 1,
                    call_lines: (0..240).step_by(18).collect(),
                },
                GraphNeighbor {
                    symbol_id: SymbolId(3),
                    name: "fb".to_string(),
                    qualified_name: "fb".to_string(),
                    kind: SymbolKind::Function,
                    file_path: "src/b.rs".to_string(),
                    start_line: 0,
                    end_line: 249,
                    edge_kind: EdgeKind::Calls,
                    depth: 1,
                    call_lines: (0..240).step_by(18).collect(),
                },
            ],
            outgoing: Vec::new(),
            total_incoming: 2,
            total_outgoing: 0,
            from_cache: true,
            lsp_note: None,
        };

        let formatted =
            format_inspect_result_with_context(&res, GraphDirection::Incoming, &dir, true, 5);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(formatted.contains("call-site line cap reached"));
        assert!(formatted.contains("src/b.rs:1-250"));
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
