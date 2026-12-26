//! Typed LSP JSON-RPC 2.0 client layered over `LspTransport`.
//!
//! Handles concurrent server-initiated requests (`workspace/configuration`,
//! `window/workDoneProgress/create`, capability registration), ignores unsolicited notifications
//! and late responses with mismatched IDs, and preserves raw `CallHierarchyItem` JSON so
//! server-specific `data` fields round-trip intact into `incomingCalls`/`outgoingCalls`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::error::{Result, SetuError};
use crate::lsp::config::LspServerSpec;
use crate::lsp::coords::{LspPosition, LspRange, path_to_file_uri};
use crate::lsp::transport::LspTransport;
use crate::mcp::protocol::{JsonRpcResponse, METHOD_NOT_FOUND};

/// Subset of server capabilities used by Setu's lazy LSP enrichment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LspCapabilities {
    pub(crate) references: bool,
    pub(crate) definition: bool,
    pub(crate) call_hierarchy: bool,
    pub(crate) diagnostic: bool,
}

/// Normalized LSP diagnostic entry captured from `textDocument/publishDiagnostics`
/// or `textDocument/diagnostic`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspDiagnostic {
    pub(crate) line: u32,
    pub(crate) col: u32,
    /// LSP severity: 1=error, 2=warning, 3=info, 4=hint.
    pub(crate) severity: u8,
    pub(crate) message: String,
}

/// Resolved LSP `Location` (or normalized `LocationLink` target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspLocation {
    pub(crate) uri: String,
    pub(crate) range: LspRange,
}

/// LSP `CallHierarchyItem` preserving exact wire JSON for round-tripping `data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspCallHierarchyItem {
    pub(crate) name: String,
    pub(crate) kind: u32,
    pub(crate) uri: String,
    pub(crate) range: LspRange,
    pub(crate) selection_range: LspRange,
    raw_json: String,
}

/// Incoming caller entry returned by `callHierarchy/incomingCalls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspIncomingCall {
    pub(crate) from: LspCallHierarchyItem,
    pub(crate) from_ranges: Vec<LspRange>,
}

/// Outgoing callee entry returned by `callHierarchy/outgoingCalls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LspOutgoingCall {
    pub(crate) to: LspCallHierarchyItem,
    pub(crate) from_ranges: Vec<LspRange>,
}

const SERVER_STATUS_UNKNOWN: u8 = 0;
const SERVER_STATUS_BUSY: u8 = 1;
const SERVER_STATUS_QUIESCENT: u8 = 2;

/// Synchronous, deadline-bounded LSP JSON-RPC 2.0 client over `LspTransport`.
pub(crate) struct LspClient {
    transport: LspTransport,
    next_id: AtomicU64,
    capabilities: LspCapabilities,
    server_status: AtomicU8,
    active_progress: Mutex<HashSet<String>>,
    diagnostics: Mutex<HashMap<String, Vec<LspDiagnostic>>>,
    diag_generation: Mutex<HashMap<String, u64>>,
}

impl LspClient {
    /// Spawns a language server subprocess and wraps its stdio transport.
    pub(crate) fn spawn(spec: &LspServerSpec, root_dir: &Path) -> Result<Self> {
        let transport = LspTransport::spawn(spec, root_dir)?;
        Ok(Self::from_transport(transport))
    }

    /// Wraps an existing `LspTransport` (used directly by in-process mock server tests).
    pub(crate) fn from_transport(transport: LspTransport) -> Self {
        Self {
            transport,
            next_id: AtomicU64::new(1),
            capabilities: LspCapabilities::default(),
            server_status: AtomicU8::new(SERVER_STATUS_UNKNOWN),
            active_progress: Mutex::new(HashSet::new()),
            diagnostics: Mutex::new(HashMap::new()),
            diag_generation: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `true` when the server has signaled active indexing or non-quiescent status.
    pub(crate) fn is_indexing(&self) -> bool {
        if self.server_status.load(Ordering::Relaxed) == SERVER_STATUS_BUSY {
            return true;
        }
        self.active_progress
            .lock()
            .map(|set| !set.is_empty())
            .unwrap_or(false)
    }

    /// Waits for an actively indexing server to become quiescent/idle up to `timeout`.
    ///
    /// Returns `true` when the server became ready (or was not indexing), `false` if `timeout`
    /// elapsed while still indexing or if the transport errored before becoming ready.
    pub(crate) fn wait_until_ready(&self, timeout: Duration) -> bool {
        if !self.is_indexing() {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while self.is_indexing() {
            if Instant::now() >= deadline {
                return false;
            }
            let Ok(raw) = self.transport.recv_raw(deadline) else {
                return false;
            };
            let Ok(incoming) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            if let Some(req_method) = incoming.get("method").and_then(Value::as_str) {
                if let Some(req_id) = incoming.get("id")
                    && !req_id.is_null()
                {
                    if self
                        .handle_server_request(req_id.clone(), req_method, incoming.get("params"))
                        .is_err()
                    {
                        return false;
                    }
                } else {
                    self.handle_notification(req_method, incoming.get("params"));
                }
            }
        }
        true
    }

    /// Returns the capabilities negotiated during `initialize`.
    pub(crate) fn capabilities(&self) -> LspCapabilities {
        self.capabilities
    }

    /// Returns `true` when the underlying server process is still running.
    pub(crate) fn is_alive(&self) -> bool {
        self.transport.is_alive()
    }

    /// Sends a JSON-RPC 2.0 notification without waiting for a response.
    pub(crate) fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let payload = serde_json::to_vec(&msg).map_err(|err| {
            SetuError::Lsp(format!("failed to serialize LSP notification: {err}"))
        })?;
        self.transport.send_raw(&payload)
    }

    /// Sends a JSON-RPC 2.0 request and waits until the matching response arrives or times out.
    ///
    /// Server-initiated requests received while waiting are answered inline so the server cannot
    /// deadlock; notifications and responses for other request IDs are ignored.
    pub(crate) fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let payload = serde_json::to_vec(&msg)
            .map_err(|err| SetuError::Lsp(format!("failed to serialize LSP request: {err}")))?;
        self.transport.send_raw(&payload)?;

        let deadline = Instant::now() + timeout;
        loop {
            let raw = self.transport.recv_raw(deadline)?;
            let incoming: Value = serde_json::from_slice(&raw)
                .map_err(|err| SetuError::Lsp(format!("invalid JSON from LSP server: {err}")))?;

            if let Some(req_method) = incoming.get("method").and_then(Value::as_str) {
                if let Some(req_id) = incoming.get("id")
                    && !req_id.is_null()
                {
                    self.handle_server_request(req_id.clone(), req_method, incoming.get("params"))?;
                } else {
                    self.handle_notification(req_method, incoming.get("params"));
                }
                continue;
            }

            if incoming.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }

            if let Some(err) = incoming.get("error") {
                let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32_603);
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(SetuError::Lsp(format!(
                    "LSP '{method}' error {code}: {message}"
                )));
            }

            return Ok(incoming.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Performs the LSP `initialize` -> `initialized` handshake and records server capabilities.
    pub(crate) fn initialize(
        &mut self,
        root_dir: &Path,
        timeout: Duration,
    ) -> Result<LspCapabilities> {
        let root_uri = path_to_file_uri(root_dir)?;
        let folder_name = root_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{
                "uri": root_uri,
                "name": folder_name,
            }],
            "capabilities": {
                "textDocument": {
                    "references": {},
                    "definition": {},
                    "callHierarchy": {},
                    "publishDiagnostics": {},
                    "diagnostic": {},
                },
                "window": {
                    "workDoneProgress": true,
                },
                "experimental": {
                    "serverStatusNotification": true,
                },
            },
        });

        let result = self.request("initialize", params, timeout)?;
        let caps_val = result.get("capabilities").unwrap_or(&Value::Null);
        let caps = LspCapabilities {
            references: capability_enabled(caps_val, "referencesProvider"),
            definition: capability_enabled(caps_val, "definitionProvider"),
            call_hierarchy: capability_enabled(caps_val, "callHierarchyProvider"),
            diagnostic: capability_enabled(caps_val, "diagnosticProvider"),
        };
        self.capabilities = caps;
        self.notify("initialized", json!({}))?;
        Ok(caps)
    }

    /// Sends `textDocument/didOpen`.
    pub(crate) fn did_open(
        &self,
        uri: &str,
        language_id: &str,
        version: i32,
        text: &str,
    ) -> Result<()> {
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": version,
                    "text": text,
                },
            }),
        )
    }

    /// Sends `textDocument/didChange` with full-text synchronization.
    pub(crate) fn did_change(&self, uri: &str, version: i32, text: &str) -> Result<()> {
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {
                    "uri": uri,
                    "version": version,
                },
                "contentChanges": [{
                    "text": text,
                }],
            }),
        )
    }

    /// Sends `textDocument/didClose`.
    pub(crate) fn did_close(&self, uri: &str) -> Result<()> {
        self.notify(
            "textDocument/didClose",
            json!({
                "textDocument": {
                    "uri": uri,
                },
            }),
        )
    }

    /// Queries `textDocument/references`, normalizing `null` to an empty `Vec`.
    pub(crate) fn references(
        &self,
        uri: &str,
        pos: LspPosition,
        include_declaration: bool,
        timeout: Duration,
    ) -> Result<Vec<LspLocation>> {
        let params = json!({
            "textDocument": { "uri": uri },
            "position": position_json(pos),
            "context": { "includeDeclaration": include_declaration },
        });
        let result = self.request("textDocument/references", params, timeout)?;
        parse_locations_array(&result)
    }

    /// Queries `textDocument/definition`, handling `null`, single `Location`, `Location[]`, and
    /// `LocationLink[]` responses.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn definition(
        &self,
        uri: &str,
        pos: LspPosition,
        timeout: Duration,
    ) -> Result<Vec<LspLocation>> {
        let params = json!({
            "textDocument": { "uri": uri },
            "position": position_json(pos),
        });
        let result = self.request("textDocument/definition", params, timeout)?;
        parse_definition_result(&result)
    }

    /// Queries `textDocument/prepareCallHierarchy`, preserving raw item JSON for follow-up calls.
    pub(crate) fn prepare_call_hierarchy(
        &self,
        uri: &str,
        pos: LspPosition,
        timeout: Duration,
    ) -> Result<Vec<LspCallHierarchyItem>> {
        let params = json!({
            "textDocument": { "uri": uri },
            "position": position_json(pos),
        });
        let result = self.request("textDocument/prepareCallHierarchy", params, timeout)?;
        let Some(items) = result.as_array() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            out.push(parse_call_hierarchy_item(item)?);
        }
        Ok(out)
    }

    /// Queries `callHierarchy/incomingCalls`, forwarding `item`'s exact raw JSON.
    pub(crate) fn incoming_calls(
        &self,
        item: &LspCallHierarchyItem,
        timeout: Duration,
    ) -> Result<Vec<LspIncomingCall>> {
        let raw_item: Value = serde_json::from_str(&item.raw_json)
            .map_err(|err| SetuError::Lsp(format!("corrupt CallHierarchyItem raw JSON: {err}")))?;
        let params = json!({ "item": raw_item });
        let result = self.request("callHierarchy/incomingCalls", params, timeout)?;
        let Some(entries) = result.as_array() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let from_val = entry.get("from").ok_or_else(|| {
                SetuError::Lsp("incomingCalls entry missing 'from' field".to_string())
            })?;
            let from = parse_call_hierarchy_item(from_val)?;
            let from_ranges = parse_ranges_field(entry, "fromRanges");
            out.push(LspIncomingCall { from, from_ranges });
        }
        Ok(out)
    }

    /// Queries `callHierarchy/outgoingCalls`, forwarding `item`'s exact raw JSON.
    pub(crate) fn outgoing_calls(
        &self,
        item: &LspCallHierarchyItem,
        timeout: Duration,
    ) -> Result<Vec<LspOutgoingCall>> {
        let raw_item: Value = serde_json::from_str(&item.raw_json)
            .map_err(|err| SetuError::Lsp(format!("corrupt CallHierarchyItem raw JSON: {err}")))?;
        let params = json!({ "item": raw_item });
        let result = self.request("callHierarchy/outgoingCalls", params, timeout)?;
        let Some(entries) = result.as_array() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let to_val = entry.get("to").ok_or_else(|| {
                SetuError::Lsp("outgoingCalls entry missing 'to' field".to_string())
            })?;
            let to = parse_call_hierarchy_item(to_val)?;
            let from_ranges = parse_ranges_field(entry, "fromRanges");
            out.push(LspOutgoingCall { to, from_ranges });
        }
        Ok(out)
    }

    /// Performs best-effort `shutdown` + `exit` and terminates the underlying transport.
    pub(crate) fn shutdown(&mut self, timeout: Duration) -> Result<()> {
        let _ = self.request("shutdown", Value::Null, timeout);
        let _ = self.notify("exit", Value::Null);
        self.transport.terminate();
        Ok(())
    }

    /// Snapshots current `publishDiagnostics` generation counters for `uris`.
    pub(crate) fn snapshot_diag_generations(&self, uris: &[String]) -> HashMap<String, u64> {
        let mut out = HashMap::with_capacity(uris.len());
        if let Ok(gens) = self.diag_generation.lock() {
            for uri in uris {
                let norm = normalize_uri(uri);
                let g = gens.get(&norm).copied().unwrap_or(0);
                out.insert(norm, g);
            }
        }
        out
    }

    /// Returns a clone of the latest cached diagnostics for `uri`.
    pub(crate) fn diagnostics_for(&self, uri: &str) -> Vec<LspDiagnostic> {
        let norm = normalize_uri(uri);
        self.diagnostics
            .lock()
            .ok()
            .and_then(|map| map.get(&norm).cloned())
            .unwrap_or_default()
    }

    /// Waits up to `timeout` for fresh `textDocument/publishDiagnostics` notifications on all
    /// `uris`, returning early as soon as every URI's generation advances past `before_gens`.
    ///
    /// Returns the list of URIs that received a fresh notification before the deadline.
    pub(crate) fn wait_for_diagnostics(
        &self,
        uris: &[String],
        before_gens: &HashMap<String, u64>,
        timeout: Duration,
    ) -> Vec<String> {
        if uris.is_empty() {
            return Vec::new();
        }
        let targets: Vec<String> = uris.iter().map(|u| normalize_uri(u)).collect();
        let all_fresh = || {
            let Ok(gens) = self.diag_generation.lock() else {
                return false;
            };
            targets.iter().all(|uri| {
                let before = before_gens.get(uri).copied().unwrap_or(0);
                gens.get(uri).copied().unwrap_or(0) > before
            })
        };

        let deadline = Instant::now() + timeout;
        while !all_fresh() && Instant::now() < deadline {
            let Ok(raw) = self.transport.recv_raw(deadline) else {
                break;
            };
            let Ok(incoming) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            if let Some(req_method) = incoming.get("method").and_then(Value::as_str) {
                if let Some(req_id) = incoming.get("id")
                    && !req_id.is_null()
                {
                    if self
                        .handle_server_request(req_id.clone(), req_method, incoming.get("params"))
                        .is_err()
                    {
                        break;
                    }
                } else {
                    self.handle_notification(req_method, incoming.get("params"));
                }
            }
        }

        let Ok(gens) = self.diag_generation.lock() else {
            return Vec::new();
        };
        targets
            .into_iter()
            .filter(|uri| {
                let before = before_gens.get(uri).copied().unwrap_or(0);
                gens.get(uri).copied().unwrap_or(0) > before
            })
            .collect()
    }

    /// Queries `textDocument/diagnostic` (pull diagnostics) for `uri`.
    pub(crate) fn pull_diagnostics(
        &self,
        uri: &str,
        timeout: Duration,
    ) -> Result<Vec<LspDiagnostic>> {
        let params = json!({
            "textDocument": { "uri": uri },
        });
        let result = self.request("textDocument/diagnostic", params, timeout)?;
        let items = result
            .get("items")
            .and_then(Value::as_array)
            .map(|arr| parse_diagnostics_array(arr))
            .unwrap_or_default();
        let norm = normalize_uri(uri);
        if let Ok(mut map) = self.diagnostics.lock() {
            map.insert(norm.clone(), items.clone());
        }
        if let Ok(mut gens) = self.diag_generation.lock() {
            let entry = gens.entry(norm).or_insert(0);
            *entry = entry.saturating_add(1);
        }
        Ok(items)
    }

    fn handle_notification(&self, method: &str, params: Option<&Value>) {
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(params) = params else {
                    return;
                };
                let Some(raw_uri) = params.get("uri").and_then(Value::as_str) else {
                    return;
                };
                let items = params
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .map(|arr| parse_diagnostics_array(arr))
                    .unwrap_or_default();
                let norm = normalize_uri(raw_uri);
                if let Ok(mut map) = self.diagnostics.lock() {
                    map.insert(norm.clone(), items);
                }
                if let Ok(mut gens) = self.diag_generation.lock() {
                    let entry = gens.entry(norm).or_insert(0);
                    *entry = entry.saturating_add(1);
                }
            }
            "experimental/serverStatus" => {
                if let Some(quiescent) = params
                    .and_then(|p| p.get("quiescent"))
                    .and_then(Value::as_bool)
                {
                    let next = if quiescent {
                        SERVER_STATUS_QUIESCENT
                    } else {
                        SERVER_STATUS_BUSY
                    };
                    self.server_status.store(next, Ordering::Relaxed);
                }
            }
            "$/progress" => {
                let Some(params) = params else {
                    return;
                };
                let token = match params.get("token") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => return,
                };
                let kind = params
                    .get("value")
                    .and_then(|v| v.get("kind"))
                    .and_then(Value::as_str);
                if let Ok(mut set) = self.active_progress.lock() {
                    match kind {
                        Some("begin") => {
                            set.insert(token);
                        }
                        Some("end") => {
                            set.remove(&token);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_server_request(&self, id: Value, method: &str, params: Option<&Value>) -> Result<()> {
        let response = match method {
            "workspace/configuration" => {
                let count = params
                    .and_then(|p| p.get("items"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                JsonRpcResponse::ok(id, Value::Array(vec![Value::Null; count]))
            }
            "window/workDoneProgress/create"
            | "client/registerCapability"
            | "client/unregisterCapability" => JsonRpcResponse::ok(id, Value::Null),
            _ => JsonRpcResponse::err(id, METHOD_NOT_FOUND, "method not supported"),
        };
        self.transport
            .send_raw(response.to_json_string().as_bytes())
    }
}

fn normalize_uri(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("FILE://") {
        format!("file://{rest}")
    } else if let Some(rest) = uri.strip_prefix("File://") {
        format!("file://{rest}")
    } else {
        uri.to_string()
    }
}

fn parse_diagnostics_array(arr: &[Value]) -> Vec<LspDiagnostic> {
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(range) = item.get("range").and_then(parse_range) else {
            continue;
        };
        let severity = item
            .get("severity")
            .and_then(Value::as_u64)
            .and_then(|s| u8::try_from(s).ok())
            .map(|s| s.clamp(1, 4))
            .unwrap_or(1);
        let message = item
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .replace('\n', " ");
        out.push(LspDiagnostic {
            line: range.start.line,
            col: range.start.character,
            severity,
            message,
        });
    }
    out
}

fn capability_enabled(caps: &Value, key: &str) -> bool {
    matches!(caps.get(key), Some(Value::Bool(true) | Value::Object(_)))
}

fn position_json(pos: LspPosition) -> Value {
    json!({
        "line": pos.line,
        "character": pos.character,
    })
}

fn parse_position(val: &Value) -> Option<LspPosition> {
    let line = u32::try_from(val.get("line")?.as_u64()?).ok()?;
    let character = u32::try_from(val.get("character")?.as_u64()?).ok()?;
    Some(LspPosition { line, character })
}

fn parse_range(val: &Value) -> Option<LspRange> {
    let start = parse_position(val.get("start")?)?;
    let end = parse_position(val.get("end")?)?;
    Some(LspRange { start, end })
}

fn parse_ranges_field(obj: &Value, field: &str) -> Vec<LspRange> {
    obj.get(field)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_range).collect())
        .unwrap_or_default()
}

fn parse_location(val: &Value) -> Option<LspLocation> {
    let uri = val.get("uri")?.as_str()?.to_string();
    let range = parse_range(val.get("range")?)?;
    Some(LspLocation { uri, range })
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_location_link(val: &Value) -> Option<LspLocation> {
    let uri = val.get("targetUri")?.as_str()?.to_string();
    let range_val = val
        .get("targetSelectionRange")
        .or_else(|| val.get("targetRange"))?;
    let range = parse_range(range_val)?;
    Some(LspLocation { uri, range })
}

fn parse_locations_array(val: &Value) -> Result<Vec<LspLocation>> {
    if val.is_null() {
        return Ok(Vec::new());
    }
    let arr = val.as_array().ok_or_else(|| {
        SetuError::Lsp("expected array or null for LSP references result".to_string())
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let loc = parse_location(item).ok_or_else(|| {
            SetuError::Lsp("malformed LSP Location in references result".to_string())
        })?;
        out.push(loc);
    }
    Ok(out)
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_definition_result(val: &Value) -> Result<Vec<LspLocation>> {
    if val.is_null() {
        return Ok(Vec::new());
    }
    if val.is_object() {
        let loc = parse_location(val)
            .or_else(|| parse_location_link(val))
            .ok_or_else(|| SetuError::Lsp("malformed LSP definition Location".to_string()))?;
        return Ok(vec![loc]);
    }
    let arr = val
        .as_array()
        .ok_or_else(|| SetuError::Lsp("unexpected shape for LSP definition result".to_string()))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let loc = parse_location(item)
            .or_else(|| parse_location_link(item))
            .ok_or_else(|| SetuError::Lsp("malformed entry in LSP definition array".to_string()))?;
        out.push(loc);
    }
    Ok(out)
}

fn parse_call_hierarchy_item(val: &Value) -> Result<LspCallHierarchyItem> {
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| SetuError::Lsp("CallHierarchyItem missing 'name'".to_string()))?
        .to_string();
    let kind = val
        .get("kind")
        .and_then(Value::as_u64)
        .and_then(|k| u32::try_from(k).ok())
        .ok_or_else(|| SetuError::Lsp("CallHierarchyItem missing/invalid 'kind'".to_string()))?;
    let uri = val
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| SetuError::Lsp("CallHierarchyItem missing 'uri'".to_string()))?
        .to_string();
    let range = val
        .get("range")
        .and_then(parse_range)
        .ok_or_else(|| SetuError::Lsp("CallHierarchyItem missing/invalid 'range'".to_string()))?;
    let selection_range = val
        .get("selectionRange")
        .and_then(parse_range)
        .ok_or_else(|| {
            SetuError::Lsp("CallHierarchyItem missing/invalid 'selectionRange'".to_string())
        })?;
    let raw_json = serde_json::to_string(val)
        .map_err(|err| SetuError::Lsp(format!("failed to serialize CallHierarchyItem: {err}")))?;
    Ok(LspCallHierarchyItem {
        name,
        kind,
        uri,
        range,
        selection_range,
        raw_json,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{self, BufReader, Read, Write};
    use std::path::Path;
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::{LspCapabilities, LspClient};
    use crate::error::SetuError;
    use crate::lsp::coords::{LspPosition, LspRange};
    use crate::lsp::transport::{LspTransport, read_lsp_frame, write_lsp_frame};

    #[derive(Default)]
    struct SharedPipe {
        buf: VecDeque<u8>,
        closed: bool,
    }

    #[derive(Clone, Default)]
    struct Pipe {
        inner: Arc<(Mutex<SharedPipe>, Condvar)>,
    }

    impl Pipe {
        fn close(&self) {
            let (lock, cv) = &*self.inner;
            let mut state = lock.lock().unwrap();
            state.closed = true;
            cv.notify_all();
        }
    }

    struct PipeReader(Pipe);
    struct PipeWriter(Pipe);

    impl Read for PipeReader {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.0.inner;
            let mut state = lock.lock().unwrap();
            while state.buf.is_empty() && !state.closed {
                state = cv.wait(state).unwrap();
            }
            if state.buf.is_empty() {
                return Ok(0);
            }
            let count = dst.len().min(state.buf.len());
            for slot in &mut dst[..count] {
                *slot = state.buf.pop_front().unwrap();
            }
            Ok(count)
        }
    }

    impl Write for PipeWriter {
        fn write(&mut self, src: &[u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.0.inner;
            let mut state = lock.lock().unwrap();
            if state.closed {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            }
            state.buf.extend(src);
            cv.notify_all();
            Ok(src.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Drop for PipeWriter {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    fn spawn_mock<F>(handler: F) -> (LspClient, thread::JoinHandle<()>)
    where
        F: FnOnce(&mut BufReader<PipeReader>, &mut PipeWriter) + Send + 'static,
    {
        let c2s = Pipe::default();
        let s2c = Pipe::default();
        let client_transport =
            LspTransport::from_io(PipeReader(s2c.clone()), PipeWriter(c2s.clone()));
        let handle = thread::spawn(move || {
            let mut reader = BufReader::new(PipeReader(c2s));
            let mut writer = PipeWriter(s2c);
            handler(&mut reader, &mut writer);
        });
        (LspClient::from_transport(client_transport), handle)
    }

    fn recv_json(reader: &mut BufReader<PipeReader>) -> Value {
        let bytes = read_lsp_frame(reader).unwrap().unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn send_json(writer: &mut PipeWriter, value: &Value) {
        let bytes = serde_json::to_vec(value).unwrap();
        write_lsp_frame(writer, &bytes).unwrap();
    }

    fn pos(line: u32, character: u32) -> LspPosition {
        LspPosition { line, character }
    }

    fn range(sl: u32, sc: u32, el: u32, ec: u32) -> LspRange {
        LspRange {
            start: pos(sl, sc),
            end: pos(el, ec),
        }
    }

    #[test]
    fn initialize_handshake_parses_bool_and_object_caps() {
        let (mut client, server) = spawn_mock(|r, w| {
            let init = recv_json(r);
            assert_eq!(init["method"], "initialize");
            assert!(
                init["params"]["rootUri"]
                    .as_str()
                    .unwrap()
                    .starts_with("file:///")
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": init["id"],
                    "result": {
                        "capabilities": {
                            "referencesProvider": true,
                            "definitionProvider": { "workDoneProgress": true },
                            "callHierarchyProvider": false,
                        }
                    }
                }),
            );
            let initialized = recv_json(r);
            assert_eq!(initialized["method"], "initialized");
            assert!(initialized.get("id").is_none());
        });

        let caps = client
            .initialize(Path::new("/tmp/repo"), Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            caps,
            LspCapabilities {
                references: true,
                definition: true,
                call_hierarchy: false,
                diagnostic: false,
            }
        );
        assert_eq!(client.capabilities(), caps);
        server.join().unwrap();
    }

    #[test]
    fn handles_interleaved_server_requests_notifications_and_stale_ids() {
        let (client, server) = spawn_mock(|r, w| {
            let req = recv_json(r);
            assert_eq!(req["method"], "textDocument/references");

            // 1. Progress create request
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "window/workDoneProgress/create",
                    "params": { "token": "idx" }
                }),
            );
            let progress_reply = recv_json(r);
            assert_eq!(progress_reply["id"], 10);
            assert_eq!(progress_reply["result"], Value::Null);

            // 2. Workspace configuration request with 2 items
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": "cfg-1",
                    "method": "workspace/configuration",
                    "params": { "items": [{ "section": "rust" }, { "section": "foo" }] }
                }),
            );
            let cfg_reply = recv_json(r);
            assert_eq!(cfg_reply["id"], "cfg-1");
            assert_eq!(cfg_reply["result"], json!([null, null]));

            // 3. Unknown server request -> -32601
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 11,
                    "method": "custom/unsupported",
                    "params": {}
                }),
            );
            let unk_reply = recv_json(r);
            assert_eq!(unk_reply["id"], 11);
            assert_eq!(unk_reply["error"]["code"], -32601);

            // 4. Unsolicited notification + stale response for unrelated id
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": { "uri": "file:///tmp/a.rs", "diagnostics": [] }
                }),
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 999,
                    "result": []
                }),
            );

            // 5. Real response
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": [
                        {
                            "uri": "file:///tmp/a.rs",
                            "range": {
                                "start": { "line": 3, "character": 4 },
                                "end": { "line": 3, "character": 9 }
                            }
                        }
                    ]
                }),
            );
        });

        let locs = client
            .references("file:///tmp/a.rs", pos(1, 2), false, Duration::from_secs(2))
            .unwrap();
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].uri, "file:///tmp/a.rs");
        assert_eq!(locs[0].range, range(3, 4, 3, 9));
        server.join().unwrap();
    }

    #[test]
    fn document_sync_wire_format() {
        let (client, server) = spawn_mock(|r, _w| {
            let open = recv_json(r);
            assert_eq!(open["method"], "textDocument/didOpen");
            assert_eq!(open["params"]["textDocument"]["uri"], "file:///tmp/a.rs");
            assert_eq!(open["params"]["textDocument"]["languageId"], "rust");
            assert_eq!(open["params"]["textDocument"]["version"], 1);
            assert_eq!(open["params"]["textDocument"]["text"], "fn a() {}");

            let change = recv_json(r);
            assert_eq!(change["method"], "textDocument/didChange");
            assert_eq!(change["params"]["textDocument"]["version"], 2);
            assert_eq!(change["params"]["contentChanges"][0]["text"], "fn b() {}");

            let close = recv_json(r);
            assert_eq!(close["method"], "textDocument/didClose");
            assert_eq!(close["params"]["textDocument"]["uri"], "file:///tmp/a.rs");
        });

        client
            .did_open("file:///tmp/a.rs", "rust", 1, "fn a() {}")
            .unwrap();
        client
            .did_change("file:///tmp/a.rs", 2, "fn b() {}")
            .unwrap();
        client.did_close("file:///tmp/a.rs").unwrap();
        server.join().unwrap();
    }

    #[test]
    fn references_and_all_four_definition_shapes() {
        let (client, server) = spawn_mock(|r, w| {
            // references -> null
            let req = recv_json(r);
            send_json(
                w,
                &json!({ "jsonrpc": "2.0", "id": req["id"], "result": null }),
            );

            // definition -> null
            let req = recv_json(r);
            send_json(
                w,
                &json!({ "jsonrpc": "2.0", "id": req["id"], "result": null }),
            );

            // definition -> single Location
            let req = recv_json(r);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": {
                        "uri": "file:///single.rs",
                        "range": {
                            "start": { "line": 1, "character": 0 },
                            "end": { "line": 1, "character": 5 }
                        }
                    }
                }),
            );

            // definition -> Location[]
            let req = recv_json(r);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": [
                        {
                            "uri": "file:///one.rs",
                            "range": {
                                "start": { "line": 2, "character": 1 },
                                "end": { "line": 2, "character": 4 }
                            }
                        },
                        {
                            "uri": "file:///two.rs",
                            "range": {
                                "start": { "line": 5, "character": 0 },
                                "end": { "line": 5, "character": 8 }
                            }
                        }
                    ]
                }),
            );

            // definition -> LocationLink[]
            let req = recv_json(r);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": [
                        {
                            "targetUri": "file:///link_sel.rs",
                            "targetRange": {
                                "start": { "line": 10, "character": 0 },
                                "end": { "line": 20, "character": 1 }
                            },
                            "targetSelectionRange": {
                                "start": { "line": 10, "character": 3 },
                                "end": { "line": 10, "character": 7 }
                            }
                        },
                        {
                            "targetUri": "file:///link_fallback.rs",
                            "targetRange": {
                                "start": { "line": 4, "character": 0 },
                                "end": { "line": 6, "character": 1 }
                            }
                        }
                    ]
                }),
            );
        });

        let to = Duration::from_secs(2);
        assert!(
            client
                .references("file:///a.rs", pos(0, 0), true, to)
                .unwrap()
                .is_empty()
        );
        assert!(
            client
                .definition("file:///a.rs", pos(0, 0), to)
                .unwrap()
                .is_empty()
        );

        let single = client.definition("file:///a.rs", pos(0, 0), to).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].uri, "file:///single.rs");
        assert_eq!(single[0].range, range(1, 0, 1, 5));

        let arr = client.definition("file:///a.rs", pos(0, 0), to).unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[1].uri, "file:///two.rs");

        let links = client.definition("file:///a.rs", pos(0, 0), to).unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].uri, "file:///link_sel.rs");
        assert_eq!(links[0].range, range(10, 3, 10, 7));
        assert_eq!(links[1].uri, "file:///link_fallback.rs");
        assert_eq!(links[1].range, range(4, 0, 6, 1));
        server.join().unwrap();
    }

    #[test]
    fn call_hierarchy_round_trips_opaque_data() {
        let opaque_data = json!({ "serverToken": "ra-42", "nested": [1, 2, 3] });
        let item_json = json!({
            "name": "run",
            "kind": 12,
            "uri": "file:///tmp/lib.rs",
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 4, "character": 1 }
            },
            "selectionRange": {
                "start": { "line": 0, "character": 3 },
                "end": { "line": 0, "character": 6 }
            },
            "data": opaque_data
        });

        let expected_data = opaque_data.clone();
        let (client, server) = spawn_mock(move |r, w| {
            let prep = recv_json(r);
            assert_eq!(prep["method"], "textDocument/prepareCallHierarchy");
            send_json(
                w,
                &json!({ "jsonrpc": "2.0", "id": prep["id"], "result": [item_json] }),
            );

            let inc = recv_json(r);
            assert_eq!(inc["method"], "callHierarchy/incomingCalls");
            assert_eq!(inc["params"]["item"]["data"], expected_data);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": inc["id"],
                    "result": [{
                        "from": {
                            "name": "caller",
                            "kind": 12,
                            "uri": "file:///tmp/main.rs",
                            "range": {
                                "start": { "line": 2, "character": 0 },
                                "end": { "line": 5, "character": 1 }
                            },
                            "selectionRange": {
                                "start": { "line": 2, "character": 3 },
                                "end": { "line": 2, "character": 9 }
                            }
                        },
                        "fromRanges": [{
                            "start": { "line": 3, "character": 4 },
                            "end": { "line": 3, "character": 7 }
                        }]
                    }]
                }),
            );

            let out = recv_json(r);
            assert_eq!(out["method"], "callHierarchy/outgoingCalls");
            assert_eq!(out["params"]["item"]["data"], expected_data);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": out["id"],
                    "result": [{
                        "to": {
                            "name": "helper",
                            "kind": 12,
                            "uri": "file:///tmp/helper.rs",
                            "range": {
                                "start": { "line": 0, "character": 0 },
                                "end": { "line": 2, "character": 1 }
                            },
                            "selectionRange": {
                                "start": { "line": 0, "character": 3 },
                                "end": { "line": 0, "character": 9 }
                            }
                        },
                        "fromRanges": [{
                            "start": { "line": 1, "character": 4 },
                            "end": { "line": 1, "character": 10 }
                        }]
                    }]
                }),
            );
        });

        let to = Duration::from_secs(2);
        let items = client
            .prepare_call_hierarchy("file:///tmp/lib.rs", pos(0, 3), to)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "run");

        let incoming = client.incoming_calls(&items[0], to).unwrap();
        assert_eq!(incoming.len(), 1);
        assert_eq!(incoming[0].from.name, "caller");
        assert_eq!(incoming[0].from_ranges, vec![range(3, 4, 3, 7)]);

        let outgoing = client.outgoing_calls(&items[0], to).unwrap();
        assert_eq!(outgoing.len(), 1);
        assert_eq!(outgoing[0].to.name, "helper");
        assert_eq!(outgoing[0].from_ranges, vec![range(1, 4, 1, 10)]);
        server.join().unwrap();
    }

    #[test]
    fn jsonrpc_error_timeout_eof_and_shutdown() {
        // JSON-RPC error response
        let (client, server) = spawn_mock(|r, w| {
            let req = recv_json(r);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "error": { "code": -32602, "message": "bad params" }
                }),
            );
        });
        let err = client
            .request("test/err", Value::Null, Duration::from_secs(2))
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(err.to_string().contains("-32602"));
        assert!(err.to_string().contains("bad params"));
        server.join().unwrap();

        // Timeout
        let (client, server) = spawn_mock(|r, _w| {
            let _req = recv_json(r);
            thread::sleep(Duration::from_millis(200));
        });
        let err = client
            .request("test/stall", Value::Null, Duration::from_millis(40))
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(err.to_string().contains("timed out"));
        server.join().unwrap();

        // Unexpected EOF
        let (client, server) = spawn_mock(|r, _w| {
            let _req = recv_json(r);
            // drop writer immediately -> EOF
        });
        let err = client
            .request("test/eof", Value::Null, Duration::from_secs(2))
            .unwrap_err();
        assert!(matches!(err, SetuError::Lsp(_)));
        assert!(err.to_string().contains("closed stdout"));
        server.join().unwrap();

        // Clean shutdown sends shutdown + exit
        let (mut client, server) = spawn_mock(|r, w| {
            let sd = recv_json(r);
            assert_eq!(sd["method"], "shutdown");
            send_json(
                w,
                &json!({ "jsonrpc": "2.0", "id": sd["id"], "result": null }),
            );
            let ex = recv_json(r);
            assert_eq!(ex["method"], "exit");
            assert!(ex.get("id").is_none());
        });
        client.shutdown(Duration::from_secs(2)).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn tracks_server_status_and_progress_and_waits_until_ready() {
        let (client, server) = spawn_mock(|r, w| {
            let req = recv_json(r);
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "experimental/serverStatus",
                    "params": { "health": "ok", "quiescent": false }
                }),
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "$/progress",
                    "params": { "token": "idx", "value": { "kind": "begin", "title": "Indexing" } }
                }),
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "id": req["id"],
                    "result": []
                }),
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "$/progress",
                    "params": { "token": "idx", "value": { "kind": "end" } }
                }),
            );
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "experimental/serverStatus",
                    "params": { "health": "ok", "quiescent": true }
                }),
            );
        });

        let locs = client
            .references("file:///tmp/a.rs", pos(0, 0), false, Duration::from_secs(2))
            .unwrap();
        assert!(locs.is_empty());
        assert!(client.is_indexing());
        assert!(client.wait_until_ready(Duration::from_secs(2)));
        assert!(!client.is_indexing());
        server.join().unwrap();
    }

    #[test]
    fn captures_publish_diagnostics_and_returns_early_on_fresh_generation() {
        let uri = "file:///tmp/diag.rs".to_string();
        let before = std::collections::HashMap::new();
        let uri_c = uri.clone();
        let (client, server) = spawn_mock(move |_r, w| {
            send_json(
                w,
                &json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": {
                        "uri": uri_c,
                        "diagnostics": [
                            {
                                "range": {
                                    "start": { "line": 4, "character": 7 },
                                    "end": { "line": 4, "character": 10 }
                                },
                                "severity": 1,
                                "message": "cannot find value `foo`"
                            },
                            {
                                "range": {
                                    "start": { "line": 9, "character": 2 },
                                    "end": { "line": 9, "character": 5 }
                                },
                                "severity": 2,
                                "message": "unused variable `x`"
                            }
                        ]
                    }
                }),
            );
        });

        let fresh = client.wait_for_diagnostics(
            std::slice::from_ref(&uri),
            &before,
            Duration::from_secs(2),
        );
        assert_eq!(fresh, vec![uri.clone()]);
        let diags = client.diagnostics_for(&uri);
        assert_eq!(diags.len(), 2);
        assert_eq!(diags[0].line, 4);
        assert_eq!(diags[0].col, 7);
        assert_eq!(diags[0].severity, 1);
        assert!(diags[0].message.contains("cannot find value"));
        assert_eq!(diags[1].severity, 2);
        server.join().unwrap();
    }
}
