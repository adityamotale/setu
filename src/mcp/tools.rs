//! Compact MCP tool schemas, argument validation, and token-efficient plain-text formatting.

use serde_json::{Value, json};

use crate::graph::resolve::SymbolTarget;
use crate::graph::{GraphDirection, GraphEngine, GraphNeighbor, InspectRequest, InspectResult};
use crate::lsp::LspPool;
use crate::search::{
    AnchorSearchQuery, MatchTier, RepoMapRequest, ResolvedAnchorOwner, SymbolSearchQuery,
};
use crate::types::{AnchorScope, EdgeKind, Language, SymbolId, SymbolKind};
use crate::workspace::WorkspaceIndex;

const VALID_KINDS: &str = "function|method|struct|class|enum|trait|interface|type_alias|const|static|module|component|macro";
const VALID_SCOPES: &str = "ui_text|i18n|route|config_env|error_msg|docs";
const VALID_LANGUAGES: &str = "rust|python|javascript|typescript|html|css|dart|yaml|toml|json|sql|markdown|go|env|shell|svelte|vue|proto|c|cpp|makefile";
const VALID_DIRECTIONS: &str = "both|incoming|outgoing";

/// Returns compact MCP `tools/list` schema definitions for all 4 Setu tools.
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
            "name": "search_symbols",
            "description": "Search code symbols (exact/prefix/BM25F/trigram) returning [sym:N] IDs and 1-based line ranges. Replaces rg for definitions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "default": 10 },
                    "kind": { "type": "string", "description": VALID_KINDS },
                    "language": { "type": "string" },
                    "path_prefix": { "type": "string" },
                    "include_tests": { "type": "boolean", "default": true }
                },
                "required": ["query"]
            }
        },
        {
            "name": "search_anchored",
            "description": "Search UI text, i18n, routes, config/env, errors, or docs with 1-based lines and enclosing owner=. Replaces rg for literals.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "default": 10 },
                    "scope": { "type": "string", "description": VALID_SCOPES },
                    "path_prefix": { "type": "string" },
                    "include_tests": { "type": "boolean", "default": true }
                },
                "required": ["query"]
            }
        },
        {
            "name": "inspect_symbol",
            "description": "Compiler-accurate callers/callees/refs via LSP with 1-based call-site lines (at L...). Pass name directly (no search_symbols needed) or symbol_id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol_id": { "type": "integer", "description": "ID from [sym:N]" },
                    "name": { "type": "string", "description": "Symbol or qualified name" },
                    "file_path": { "type": "string", "description": "Optional relative path disambiguator" },
                    "direction": { "type": "string", "enum": ["both", "incoming", "outgoing"], "default": "both" },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 2, "default": 1 },
                    "max_edges": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "force_refresh": { "type": "boolean", "default": false }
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

fn parse_language(raw: &str) -> Result<Language, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rust" | "rs" => Ok(Language::Rust),
        "python" | "py" => Ok(Language::Python),
        "javascript" | "js" => Ok(Language::JavaScript),
        "typescript" | "ts" => Ok(Language::TypeScript),
        "html" => Ok(Language::Html),
        "css" => Ok(Language::Css),
        "dart" => Ok(Language::Dart),
        "yaml" | "yml" => Ok(Language::Yaml),
        "toml" => Ok(Language::Toml),
        "json" => Ok(Language::Json),
        "sql" => Ok(Language::Sql),
        "markdown" | "md" => Ok(Language::Markdown),
        "go" => Ok(Language::Go),
        "env" => Ok(Language::Env),
        "shell" | "sh" => Ok(Language::Shell),
        "svelte" => Ok(Language::Svelte),
        "vue" => Ok(Language::Vue),
        "proto" => Ok(Language::Proto),
        "c" => Ok(Language::C),
        "cpp" | "c++" => Ok(Language::Cpp),
        "makefile" => Ok(Language::Makefile),
        other => Err(format!(
            "invalid language '{other}'; expected one of: {VALID_LANGUAGES}"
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

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(format!("parameter '{key}' must be a string")),
        None => Err(format!("missing required parameter '{key}'")),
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

    Ok(ParsedInspectArgs {
        target,
        direction,
        depth,
        max_edges,
        force_refresh,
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

/// Formats an `InspectResult` with 1-based line numbers for compact MCP display.
pub(crate) fn format_inspect_result(res: &InspectResult, direction: GraphDirection) -> String {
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
                out.push_str(&format_neighbor_line(n));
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
                out.push_str(&format_neighbor_line(n));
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
        "search_symbols" => handle_search_symbols(workspace, args),
        "search_anchored" => handle_search_anchored(workspace, args),
        "inspect_symbol" => handle_inspect_symbol(workspace, graph, lsp, args),
        other => tool_err(format!(
            "unknown tool '{other}'; available tools: get_repo_map, search_symbols, search_anchored, inspect_symbol"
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

    match workspace.inspect_symbol(graph, lsp, &req) {
        Ok(res) => tool_ok(format_inspect_result(&res, parsed.direction)),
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

fn handle_search_symbols(workspace: &WorkspaceIndex, args: &Value) -> Value {
    let query = match required_str(args, "query") {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let limit = match optional_usize(args, "limit", 10) {
        Ok(v) => v,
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
    let language = match optional_str(args, "language") {
        Ok(Some(raw)) => match parse_language(raw) {
            Ok(l) => Some(l),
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

    match workspace.search_symbols(&SymbolSearchQuery {
        query,
        limit,
        kind,
        language,
        path_prefix,
        include_tests,
    }) {
        Ok(hits) => {
            if hits.is_empty() {
                return tool_ok("no symbols matched".to_string());
            }
            let mut out = String::with_capacity(hits.len() * 96);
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
            }
            tool_ok(out)
        }
        Err(err) => tool_err(err.to_string()),
    }
}

fn handle_search_anchored(workspace: &WorkspaceIndex, args: &Value) -> Value {
    let query = match required_str(args, "query") {
        Ok(v) => v,
        Err(msg) => return tool_err(msg),
    };
    let limit = match optional_usize(args, "limit", 10) {
        Ok(v) => v,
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

    match workspace.search_anchored(&AnchorSearchQuery {
        query,
        limit,
        scope,
        path_prefix,
        include_tests,
    }) {
        Ok(hits) => {
            if hits.is_empty() {
                return tool_ok("no anchors matched".to_string());
            }
            let mut out = String::with_capacity(hits.len() * 96);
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
            }
            tool_ok(out)
        }
        Err(err) => tool_err(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileId, Symbol};

    #[test]
    fn tool_definitions_exposes_all_four_tools() {
        let defs = tool_definitions();
        let arr = defs.as_array().unwrap();
        assert_eq!(arr.len(), 4);
        let names: Vec<&str> = arr.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "get_repo_map",
                "search_symbols",
                "search_anchored",
                "inspect_symbol"
            ]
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

        let formatted = format_inspect_result(&res, GraphDirection::Both);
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

        let formatted = format_inspect_result(&res, GraphDirection::Incoming);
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
}
