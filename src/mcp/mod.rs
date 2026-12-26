//! Transport-agnostic MCP JSON-RPC 2.0 handler.
//!
//! Operates on single JSON-RPC lines so unit tests, a `stdio` shim, and a background daemon can
//! share the exact same dispatch logic. Notifications (requests without `id`) return `None`.

pub(crate) mod protocol;
mod snippets;
mod tools;

use serde_json::{Value, json};

use crate::graph::GraphEngine;
use crate::lsp::LspPool;
use crate::workspace::WorkspaceIndex;

use protocol::{
    INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, JsonRpcRequest, JsonRpcResponse,
    METHOD_NOT_FOUND, PARSE_ERROR,
};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// Result of attempting to handle a JSON-RPC line without touching `WorkspaceIndex`.
pub(crate) enum ControlOutcome {
    /// Line was handled immediately; `Some(json)` for requests, `None` for notifications.
    Handled(Option<String>),
    /// Valid `tools/call` request that requires an initialized `WorkspaceIndex`.
    NeedsWorkspace,
}

/// Handles JSON-RPC control methods (`initialize`, `ping`, `tools/list`), notifications, and
/// parse/validation errors without waiting for `WorkspaceIndex` initialization.
pub(crate) fn handle_control_method(line: &str) -> ControlOutcome {
    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => {
            return ControlOutcome::Handled(Some(
                JsonRpcResponse::err(Value::Null, PARSE_ERROR, format!("parse error: {err}"))
                    .to_json_string(),
            ));
        }
    };

    if req.jsonrpc != "2.0" {
        let id = req.id.unwrap_or(Value::Null);
        return ControlOutcome::Handled(Some(
            JsonRpcResponse::err(id, INVALID_REQUEST, "jsonrpc must be '2.0'").to_json_string(),
        ));
    }

    // Notifications omit `id` and never produce a JSON-RPC response.
    let Some(id) = req.id else {
        return ControlOutcome::Handled(None);
    };

    let response = match req.method.as_str() {
        "initialize" => {
            let version = req
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            JsonRpcResponse::ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "setu",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => JsonRpcResponse::ok(id, json!({})),
        "tools/list" => JsonRpcResponse::ok(id, json!({ "tools": tools::tool_definitions() })),
        "tools/call" => return ControlOutcome::NeedsWorkspace,
        other => JsonRpcResponse::err(id, METHOD_NOT_FOUND, format!("method not found: {other}")),
    };

    ControlOutcome::Handled(Some(response.to_json_string()))
}

/// Formats a JSON-RPC `-32603` internal error response using the request `id` if parseable.
pub(crate) fn internal_error_line(line: &str, message: impl Into<String>) -> String {
    let id = serde_json::from_str::<JsonRpcRequest>(line)
        .ok()
        .and_then(|req| req.id)
        .unwrap_or(Value::Null);
    JsonRpcResponse::err(id, INTERNAL_ERROR, message).to_json_string()
}

/// Handles a single JSON-RPC 2.0 line, synchronizing the workspace before `tools/call`.
///
/// Returns `None` for notifications (no `id`) per the JSON-RPC 2.0 specification.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn handle_jsonrpc_line(
    workspace: &mut WorkspaceIndex,
    graph: &mut GraphEngine,
    lsp: &mut LspPool,
    line: &str,
) -> Option<String> {
    handle_jsonrpc_line_with_sync(workspace, graph, lsp, line, true)
}

/// Handles a single JSON-RPC 2.0 line with explicit control over whether `tools/call` invokes
/// `workspace.sync()` prior to executing the tool.
pub(crate) fn handle_jsonrpc_line_with_sync(
    workspace: &mut WorkspaceIndex,
    graph: &mut GraphEngine,
    lsp: &mut LspPool,
    line: &str,
    sync_before_call: bool,
) -> Option<String> {
    match handle_control_method(line) {
        ControlOutcome::Handled(resp) => return resp,
        ControlOutcome::NeedsWorkspace => {}
    }

    let req: JsonRpcRequest = match serde_json::from_str(line) {
        Ok(r) => r,
        Err(err) => {
            return Some(
                JsonRpcResponse::err(Value::Null, PARSE_ERROR, format!("parse error: {err}"))
                    .to_json_string(),
            );
        }
    };

    let id = req.id?;

    let Some(params) = req.params.as_ref() else {
        return Some(JsonRpcResponse::err(id, INVALID_PARAMS, "missing params").to_json_string());
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Some(
            JsonRpcResponse::err(id, INVALID_PARAMS, "missing tool name").to_json_string(),
        );
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    if sync_before_call {
        match workspace.sync() {
            Ok(stats) => {
                if stats.added > 0 || stats.updated > 0 || stats.removed > 0 {
                    graph.clear_session_cache();
                    for rel_path in &stats.removed_paths {
                        lsp.notify_file_deleted(&workspace.repo_root().join(rel_path));
                    }
                }
            }
            Err(err) => {
                return Some(
                    JsonRpcResponse::err(id, INTERNAL_ERROR, format!("sync error: {err}"))
                        .to_json_string(),
                );
            }
        }
    }

    let result = tools::call_tool(workspace, graph, lsp, name, &args);
    Some(JsonRpcResponse::ok(id, result).to_json_string())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::lsp::LspPoolConfig;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup_workspace(
        label: &str,
    ) -> (
        TempDirGuard,
        TempDirGuard,
        WorkspaceIndex,
        GraphEngine,
        LspPool,
    ) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = std::env::temp_dir().join(format!("setu_mcp_repo_{label}_{nanos}"));
        let db = std::env::temp_dir().join(format!("setu_mcp_db_{label}_{nanos}"));
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::create_dir_all(&db).unwrap();
        fs::write(
            repo.join("src/billing.rs"),
            "pub struct BillingCard {}\n\
             pub fn render_revenue() -> &'static str {\n\
                 let _ = \"billing_failed_error\";\n\
                 \"Total Revenue\"\n\
             }\n",
        )
        .unwrap();
        fs::write(
            repo.join("src/ui.tsx"),
            "export function SummaryCard() {\n\
                 return <div>Total Revenue</div>;\n\
             }\n",
        )
        .unwrap();

        let mut ws = WorkspaceIndex::open(&repo, &db).unwrap();
        ws.sync().unwrap();
        let graph = GraphEngine::new(repo.clone());
        let lsp = LspPool::new(repo.clone(), LspPoolConfig::default());
        (TempDirGuard(repo), TempDirGuard(db), ws, graph, lsp)
    }

    fn parse_resp(line: Option<String>) -> Value {
        serde_json::from_str(&line.expect("expected JSON-RPC response")).unwrap()
    }

    #[test]
    fn lifecycle_initialize_notification_ping_and_tools_list() {
        let (_r, _d, mut ws, mut graph, mut lsp) = setup_workspace("lifecycle");

        let init = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        ));
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "setu");

        let notif = handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert!(notif.is_none());

        let ping = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        ));
        assert_eq!(ping["result"], json!({}));

        let list = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        ));
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec!["get_repo_map", "search", "inspect_symbol", "apply_edits"]
        );
    }

    #[test]
    fn tools_call_happy_paths() {
        let (_r, _d, mut ws, mut graph, mut lsp) = setup_workspace("calls");

        let map = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"get_repo_map","arguments":{"max_tokens":1000}}}"#,
        ));
        assert_eq!(map["result"]["isError"], false);
        let map_text = map["result"]["content"][0]["text"].as_str().unwrap();
        assert!(map_text.contains("src/billing.rs"));

        let syms = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"search","arguments":{"query":"BillingCard","kind":"struct","path_prefix":"src/"}}}"#,
        ));
        assert_eq!(syms["result"]["isError"], false);
        let sym_text = syms["result"]["content"][0]["text"].as_str().unwrap();
        assert!(sym_text.contains("src/billing.rs"));
        assert!(sym_text.contains("(struct, exact)"));
        assert!(sym_text.contains("1|pub struct BillingCard {}"));

        let syms_no_code = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"search","arguments":{"query":"BillingCard","mode":"symbol","include_code":false}}}"#,
        ));
        assert_eq!(syms_no_code["result"]["isError"], false);
        let sym_nc_text = syms_no_code["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(sym_nc_text.contains("(struct, exact)"));
        assert!(!sym_nc_text.contains("1|pub struct"));

        let anc = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"search","arguments":{"query":"Total Revenue","scope":"ui_text"}}}"#,
        ));
        assert_eq!(anc["result"]["isError"], false);
        let anc_text = anc["result"]["content"][0]["text"].as_str().unwrap();
        assert!(anc_text.contains("[ui_text]"));
        assert!(anc_text.contains("SummaryCard"));
        assert!(anc_text.contains("2|"));

        let auto_both = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"search","arguments":{"query":"revenue","include_code":false}}}"#,
        ));
        assert_eq!(auto_both["result"]["isError"], false);
        let auto_text = auto_both["result"]["content"][0]["text"].as_str().unwrap();
        assert!(auto_text.contains("Symbols:\n"));
        assert!(auto_text.contains("Anchors:\n"));
    }

    #[test]
    fn negative_and_edge_cases() {
        let (_r, _d, mut ws, mut graph, mut lsp) = setup_workspace("errors");

        let parse_err = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            "{not json",
        ));
        assert_eq!(parse_err["error"]["code"], PARSE_ERROR);

        let unknown_method = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":20,"method":"nope/method"}"#,
        ));
        assert_eq!(unknown_method["error"]["code"], METHOD_NOT_FOUND);

        let missing_query = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"search","arguments":{}}}"#,
        ));
        assert_eq!(missing_query["result"]["isError"], true);

        let bad_mode = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":21,"method":"tools/call","params":{"name":"search","arguments":{"query":"x","mode":"bogus"}}}"#,
        ));
        assert_eq!(bad_mode["result"]["isError"], true);

        let bad_kind = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":22,"method":"tools/call","params":{"name":"search","arguments":{"query":"x","kind":"bogus"}}}"#,
        ));
        assert_eq!(bad_kind["result"]["isError"], true);

        let bad_scope = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":"search","arguments":{"query":"x","scope":"bogus"}}}"#,
        ));
        assert_eq!(bad_scope["result"]["isError"], true);

        let missing_target = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":24,"method":"tools/call","params":{"name":"inspect_symbol","arguments":{}}}"#,
        ));
        assert_eq!(missing_target["result"]["isError"], true);

        let unknown_tool = parse_resp(handle_jsonrpc_line(
            &mut ws,
            &mut graph,
            &mut lsp,
            r#"{"jsonrpc":"2.0","id":25,"method":"tools/call","params":{"name":"does_not_exist","arguments":{}}}"#,
        ));
        assert_eq!(unknown_tool["result"]["isError"], true);
    }
}
