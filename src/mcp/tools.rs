//! Compact MCP tool schemas, argument validation, and token-efficient plain-text formatting.

use serde_json::{Value, json};

use crate::search::{
    AnchorSearchQuery, MatchTier, RepoMapRequest, ResolvedAnchorOwner, SymbolSearchQuery,
};
use crate::types::{AnchorScope, Language, SymbolKind};
use crate::workspace::WorkspaceIndex;

const VALID_KINDS: &str = "function|method|struct|class|enum|trait|interface|type_alias|const|static|module|component|macro";
const VALID_SCOPES: &str = "ui_text|i18n|route|config_env|error_msg|docs";
const VALID_LANGUAGES: &str = "rust|python|javascript|typescript|html|css|dart|yaml|toml|json|sql|markdown|go|env|shell|svelte|vue|proto|c|cpp|makefile";

/// Returns compact MCP `tools/list` schema definitions for the 3 F1/anchored tools.
pub(crate) fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_repo_map",
            "description": "Centrality-ranked AST skeleton of the repo within max_tokens with 1-based line ranges ready for direct file reads. Use for cold orientation and module discovery before running rg/grep.",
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
            "description": "Tiered symbol search (exact -> prefix -> BM25F -> trigram) ranked by centrality with 1-based line ranges and [sym:N] IDs. Prefer over rg/grep for code definitions, methods, types, and signatures.",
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
            "description": "AST-scoped search for UI text, i18n, routes, config/env keys, error messages, and doc sections with 1-based lines and enclosing owner=. Prefer over rg/grep to locate non-symbol literals alongside their owning symbol or heading.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "default": 10 },
                    "scope": { "type": "string", "description": VALID_SCOPES },
                    "path_prefix": { "type": "string" }
                },
                "required": ["query"]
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

/// Dispatches an MCP `tools/call` invocation to `workspace` and formats the result as a compact
/// MCP `content` payload.
pub(crate) fn call_tool(workspace: &WorkspaceIndex, name: &str, args: &Value) -> Value {
    match name {
        "get_repo_map" => handle_get_repo_map(workspace, args),
        "search_symbols" => handle_search_symbols(workspace, args),
        "search_anchored" => handle_search_anchored(workspace, args),
        other => tool_err(format!(
            "unknown tool '{other}'; available tools: get_repo_map, search_symbols, search_anchored"
        )),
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

    match workspace.search_anchored(&AnchorSearchQuery {
        query,
        limit,
        scope,
        path_prefix,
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
