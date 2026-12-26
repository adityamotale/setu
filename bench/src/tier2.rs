//! Tier 2 live agent A/B harness (`agy -p` / `opencode run`) for Setu MCP.
//!
//! Calibrates per-repo harness startup cost (`arm_a_init_s` / `arm_b_init_s`) on a
//! no-op prompt after pre-warming Setu's cache for Arm B, and injects a concise
//! `AGENTS.md` routing rule in Arm B via an RAII `Drop` guard so target repos are
//! always restored cleanly even on error, timeout, or panic.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{McpClient, TempDir, load_manifest, repo_root, resolve_path, utc_timestamp};

const NOOP_PROMPT: &str = "Reply with OK only. Do not call any tools.";
const ROUTING_SNIPPET: &str = "\
## Code Navigation (Setu MCP)
Use Setu MCP directly instead of `rg`/`grep`: `get_repo_map` (orientation), `search` \
(unified AST symbols + UI/i18n/routes/config/errors/docs with 1-based snippets; batch via \
`queries=[...]`), and `inspect_symbol` for call-graph/blast-radius analysis.
Trust Setu's 1-based numbered snippets without re-verifying via `rg`/`read_file` unless Setu \
errors or returns empty.
";

const SETU_TOOL_NAMES: &[&str] = &["get_repo_map", "search", "inspect_symbol"];
const GREP_TOOL_NAMES: &[&str] = &[
    "grep_search",
    "find_by_name",
    "grep",
    "ripgrep",
    "rg",
    "glob",
];
const FILE_READ_TOOL_NAMES: &[&str] = &["view_file", "read_file", "read", "sed_file", "list_dir"];
const FILE_ARG_KEYS: &[&str] = &[
    "AbsolutePath",
    "Path",
    "TargetFile",
    "file_path",
    "path",
    "file",
    "DirectoryPath",
];
const QUERY_ARG_KEYS: &[&str] = &[
    "Query",
    "query",
    "Pattern",
    "pattern",
    "CommandLine",
    "command",
    "name",
    "Name",
];

struct Tier2Args {
    harness: String,
    tasks_file: String,
    tasks: String,
    model: Option<String>,
    binary: String,
    out_dir: String,
    out_prefix: String,
    print_timeout: u64,
    multi_turn: bool,
}

#[derive(Debug, Deserialize)]
struct TasksFile {
    #[serde(default = "default_suite_name")]
    suite: String,
    tasks: Vec<TaskSpec>,
}

fn default_suite_name() -> String {
    "tier2_live_ab".to_string()
}

#[derive(Debug, Deserialize)]
struct TaskSpec {
    id: String,
    category: String,
    #[serde(alias = "repo")]
    repo_id: String,
    #[serde(default)]
    mode: Option<String>,
    prompt: String,
    #[serde(default)]
    expected_files: Vec<String>,
    #[serde(default)]
    expected_substrings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DiscoveryDef {
    file: String,
    line: u64,
}

#[derive(Debug, Deserialize)]
struct DiscoveryCaller {
    file: String,
    line: u64,
    #[serde(default)]
    #[allow(dead_code)]
    enclosing: String,
}

#[derive(Debug, Deserialize)]
struct DiscoveryContract {
    #[serde(default)]
    #[allow(dead_code)]
    repo: String,
    target_symbol: String,
    definition: DiscoveryDef,
    #[serde(default)]
    #[allow(dead_code)]
    proposed_refactor: String,
    #[serde(default)]
    production_callers: Vec<DiscoveryCaller>,
    #[serde(default)]
    test_files: Vec<String>,
    #[serde(default)]
    test_command: String,
}

#[derive(Debug, Clone, Serialize)]
struct TraceEntry {
    step: usize,
    tool: String,
    category: String,
    target: String,
}

#[derive(Debug, Clone, Serialize)]
struct ArmResult {
    arm: String,
    task_id: String,
    repo_id: String,
    status: String,
    accuracy: String,
    matched_checks: Vec<String>,
    missing_checks: Vec<String>,
    input_tokens: u64,
    output_tokens: u64,
    thinking_tokens: u64,
    cache_read_tokens: u64,
    total_tokens: u64,
    num_turns: u64,
    tool_calls_total: usize,
    setu_calls: usize,
    grep_or_rg_calls: usize,
    file_read_calls: usize,
    other_calls: usize,
    schema_reads: usize,
    unique_files_read: usize,
    unique_files_list: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified_callers: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reported_callers: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    distinct_prod_files: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contract_notes: Vec<String>,
    init_baseline_s: f64,
    raw_duration_s: f64,
    net_task_s: f64,
    conversation_id: String,
    builtin_tools_count: usize,
    setu_mcp_configured: bool,
    setu_tool_seen_in_trace: bool,
    trace: Vec<TraceEntry>,
    response_preview: String,
    error: String,
}

#[derive(Debug, Clone, Serialize)]
struct RepoCalibration {
    arm_a_init_s: f64,
    arm_b_init_s: f64,
    arm_b_prewarm_s: f64,
}

#[derive(Debug, Serialize)]
struct TaskResult {
    task_id: String,
    category: String,
    repo_id: String,
    arm_a: ArmResult,
    arm_b: ArmResult,
}

#[derive(Debug, Serialize)]
struct Tier2Report {
    suite: String,
    harness: String,
    model: String,
    binary: String,
    print_timeout_seconds: u64,
    timestamp_utc: String,
    calibrations: BTreeMap<String, RepoCalibration>,
    results: Vec<TaskResult>,
}

/// Restores a single file to its exact prior bytes (or deletes it if absent) on drop.
struct FileGuard {
    path: PathBuf,
    original: Option<Vec<u8>>,
    created_parent: Option<PathBuf>,
}

impl FileGuard {
    fn snapshot(path: PathBuf, created_parent: Option<PathBuf>) -> Result<Self, String> {
        let original = if path.is_file() {
            Some(
                std::fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?,
            )
        } else {
            None
        };
        Ok(Self {
            path,
            original,
            created_parent,
        })
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        match &self.original {
            Some(bytes) => {
                if let Some(parent) = self.path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&self.path, bytes);
            }
            None => {
                let _ = std::fs::remove_file(&self.path);
            }
        }
        if let Some(ref dir) = self.created_parent {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Combined RAII guard isolating MCP config and Arm B `AGENTS.md` routing snippet.
struct ArmEnvGuard {
    _mcp_guard: FileGuard,
    _agents_guard: Option<FileGuard>,
}

impl ArmEnvGuard {
    fn enter(
        harness: &str,
        repo_path: &Path,
        enable_setu: bool,
        binary_path: &Path,
        cache_dir: &Path,
    ) -> Result<Self, String> {
        let mcp_guard = if harness == "agy" {
            let config_dir = repo_path.join(".agents");
            let config_file = config_dir.join("mcp_config.json");
            let dir_existed = config_dir.exists();
            let guard = FileGuard::snapshot(
                config_file.clone(),
                (!dir_existed).then_some(config_dir.clone()),
            )?;
            if enable_setu {
                std::fs::create_dir_all(&config_dir)
                    .map_err(|e| format!("failed to create {}: {e}", config_dir.display()))?;
                let payload = serde_json::json!({
                    "mcpServers": {
                        "setu": {
                            "command": binary_path.display().to_string(),
                            "args": [
                                "serve",
                                "--root", repo_path.display().to_string(),
                                "--cache-dir", cache_dir.display().to_string(),
                                "--idle-secs", "30"
                            ]
                        }
                    }
                });
                let mut text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
                text.push('\n');
                std::fs::write(&config_file, text)
                    .map_err(|e| format!("failed to write {}: {e}", config_file.display()))?;
            } else if config_file.exists() {
                let _ = std::fs::remove_file(&config_file);
            }
            guard
        } else {
            let config_file = repo_path.join("opencode.json");
            let guard = FileGuard::snapshot(config_file.clone(), None)?;
            let mut existing = if guard.original.is_some() {
                guard
                    .original
                    .as_deref()
                    .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default()
            } else {
                Map::new()
            };
            let mut mcp = existing
                .get("mcp")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if enable_setu {
                let mut servers = mcp
                    .get("servers")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let entry = serde_json::json!({
                    "type": "local",
                    "command": [
                        binary_path.display().to_string(),
                        "serve",
                        "--root", repo_path.display().to_string(),
                        "--cache-dir", cache_dir.display().to_string(),
                        "--idle-secs", "30"
                    ],
                    "enabled": true,
                    "codemode": false
                });
                servers.insert("setu".to_string(), entry.clone());
                mcp.insert("servers".to_string(), Value::Object(servers));
                mcp.insert("setu".to_string(), entry);
                existing.insert("mcp".to_string(), Value::Object(mcp));
                let mut text = serde_json::to_string_pretty(&Value::Object(existing))
                    .map_err(|e| e.to_string())?;
                text.push('\n');
                std::fs::write(&config_file, text)
                    .map_err(|e| format!("failed to write {}: {e}", config_file.display()))?;
            } else if guard.original.is_some() {
                mcp.remove("setu");
                if let Some(servers) = mcp.get_mut("servers").and_then(Value::as_object_mut) {
                    servers.remove("setu");
                }
                existing.insert("mcp".to_string(), Value::Object(mcp));
                let mut text = serde_json::to_string_pretty(&Value::Object(existing))
                    .map_err(|e| e.to_string())?;
                text.push('\n');
                std::fs::write(&config_file, text)
                    .map_err(|e| format!("failed to write {}: {e}", config_file.display()))?;
            }
            guard
        };

        let agents_guard = if enable_setu {
            let agents_path = repo_path.join("AGENTS.md");
            let guard = FileGuard::snapshot(agents_path.clone(), None)?;
            let mut content = match &guard.original {
                Some(bytes) => {
                    let mut s = String::from_utf8_lossy(bytes).into_owned();
                    if !s.ends_with('\n') {
                        s.push('\n');
                    }
                    s.push('\n');
                    s
                }
                None => String::new(),
            };
            if !content.contains("## Code Navigation (Setu MCP)") {
                content.push_str(ROUTING_SNIPPET);
                std::fs::write(&agents_path, content)
                    .map_err(|e| format!("failed to write {}: {e}", agents_path.display()))?;
            }
            Some(guard)
        } else {
            None
        };

        Ok(Self {
            _mcp_guard: mcp_guard,
            _agents_guard: agents_guard,
        })
    }
}

fn parse_args(args: &[String]) -> Result<Tier2Args, String> {
    let mut out = Tier2Args {
        harness: "agy".to_string(),
        tasks_file: "bench/tier2_tasks.json".to_string(),
        tasks: "all".to_string(),
        model: None,
        binary: "./target/release/setu".to_string(),
        out_dir: "bench/results".to_string(),
        out_prefix: "tier2".to_string(),
        print_timeout: 240,
        multi_turn: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--harness" => {
                i += 1;
                out.harness = args.get(i).cloned().ok_or("missing value for --harness")?;
            }
            "--tasks-file" => {
                i += 1;
                out.tasks_file = args
                    .get(i)
                    .cloned()
                    .ok_or("missing value for --tasks-file")?;
            }
            "--tasks" => {
                i += 1;
                out.tasks = args.get(i).cloned().ok_or("missing value for --tasks")?;
            }
            "--model" => {
                i += 1;
                out.model = Some(args.get(i).cloned().ok_or("missing value for --model")?);
            }
            "--binary" => {
                i += 1;
                out.binary = args.get(i).cloned().ok_or("missing value for --binary")?;
            }
            "--out-dir" => {
                i += 1;
                out.out_dir = args.get(i).cloned().ok_or("missing value for --out-dir")?;
            }
            "--out-prefix" => {
                i += 1;
                out.out_prefix = args
                    .get(i)
                    .cloned()
                    .ok_or("missing value for --out-prefix")?;
            }
            "--print-timeout" => {
                i += 1;
                let raw = args.get(i).ok_or("missing value for --print-timeout")?;
                out.print_timeout = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --print-timeout value: {raw}"))?;
            }
            "--multi-turn" => {
                out.multi_turn = true;
            }
            "-h" | "--help" => {
                return Err("usage: setu-bench tier2 [--harness agy|opencode] \
                     [--tasks-file bench/tier2_tasks.json] [--tasks all|<csv>] \
                     [--model <slug>] [--binary <path>] [--out-dir <dir>] \
                     [--out-prefix <name>] [--print-timeout <secs>] [--multi-turn]"
                    .to_string());
            }
            other => return Err(format!("unknown argument for tier2: {other}")),
        }
        i += 1;
    }
    if out.harness != "agy" && out.harness != "opencode" {
        return Err(format!(
            "invalid --harness '{}': expected agy or opencode",
            out.harness
        ));
    }
    Ok(out)
}

fn round2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

fn compact_str(value: &str, limit: usize) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= limit {
        return normalized;
    }
    let keep = limit.saturating_sub(3);
    let mut out: String = normalized.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn parse_json_if_str(value: Value) -> Value {
    if let Value::String(ref s) = value {
        let trimmed = s.trim();
        if trimmed.starts_with('{')
            && trimmed.ends_with('}')
            && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
        {
            return parsed;
        }
    }
    value
}

fn is_grep_shell_cmd(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("git grep")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| matches!(tok, "rg" | "grep" | "ag" | "ack"))
}

fn extract_file_target(args: &Map<String, Value>, repo_root: &Path) -> Option<String> {
    for key in FILE_ARG_KEYS {
        if let Some(raw) = args.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p = Path::new(trimmed);
            if p.is_absolute()
                && let Ok(rel) = p.strip_prefix(repo_root)
            {
                return Some(rel.display().to_string());
            }
            return Some(trimmed.to_string());
        }
    }
    None
}

fn summarize_args(args: &Map<String, Value>, repo_root: &Path) -> String {
    if args.is_empty() {
        return String::new();
    }
    let fp = extract_file_target(args, repo_root);
    if let Some(ref file) = fp
        && (args.contains_key("StartLine") || args.contains_key("EndLine"))
    {
        let s = args.get("StartLine").map(val_to_inline).unwrap_or_default();
        let e = args.get("EndLine").map(val_to_inline).unwrap_or_default();
        return compact_str(&format!("{file}:{s}-{e}"), 90);
    }
    for key in QUERY_ARG_KEYS {
        if let Some(val) = args.get(*key).and_then(Value::as_str)
            && !val.trim().is_empty()
        {
            if let Some(ref file) = fp
                && *key != "Path"
                && *key != "AbsolutePath"
            {
                return compact_str(&format!("{val} ({file})"), 90);
            }
            return compact_str(val, 90);
        }
    }
    if let Some(ref file) = fp {
        return compact_str(file, 90);
    }
    if let Some(sym) = args.get("symbol_id") {
        return format!("symbol_id={}", val_to_inline(sym));
    }
    let pairs: Vec<String> = args
        .iter()
        .take(2)
        .map(|(k, v)| format!("{k}={}", val_to_inline(v)))
        .collect();
    compact_str(&pairs.join(", "), 90)
}

fn val_to_inline(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn classify_tool_call(
    tool_name: &str,
    args: &Map<String, Value>,
    repo_root: &Path,
) -> (String, String, String, Option<String>) {
    let raw = tool_name.trim();
    let lower = raw.to_ascii_lowercase();

    if lower == "call_mcp_tool" {
        let server = args
            .get("ServerName")
            .or_else(|| args.get("server_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let inner = args
            .get("ToolName")
            .or_else(|| args.get("tool_name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let inner_val = args
            .get("Arguments")
            .or_else(|| args.get("arguments"))
            .cloned()
            .unwrap_or(Value::Null);
        let parsed = parse_json_if_str(inner_val);
        let inner_args = parsed.as_object().cloned().unwrap_or_default();
        if server.eq_ignore_ascii_case("setu") || SETU_TOOL_NAMES.contains(&inner) {
            let display = if inner.is_empty() {
                "setu:mcp".to_string()
            } else {
                format!("setu:{inner}")
            };
            return (
                display,
                "setu".to_string(),
                summarize_args(&inner_args, repo_root),
                None,
            );
        }
        let display = if !server.is_empty() && !inner.is_empty() {
            format!("{server}:{inner}")
        } else if !inner.is_empty() {
            inner.to_string()
        } else {
            raw.to_string()
        };
        return (
            display,
            "other".to_string(),
            summarize_args(&inner_args, repo_root),
            None,
        );
    }

    if SETU_TOOL_NAMES.contains(&lower.as_str()) {
        return (
            format!("setu:{raw}"),
            "setu".to_string(),
            summarize_args(args, repo_root),
            None,
        );
    }
    for st in SETU_TOOL_NAMES {
        if lower.ends_with(&format!("__{st}")) || lower == format!("setu.{st}") {
            return (
                format!("setu:{st}"),
                "setu".to_string(),
                summarize_args(args, repo_root),
                None,
            );
        }
    }
    if GREP_TOOL_NAMES.contains(&lower.as_str()) {
        return (
            raw.to_string(),
            "grep".to_string(),
            summarize_args(args, repo_root),
            None,
        );
    }
    if FILE_READ_TOOL_NAMES.contains(&lower.as_str()) {
        let fp = extract_file_target(args, repo_root);
        let target = fp
            .as_deref()
            .map(|p| compact_str(p, 90))
            .unwrap_or_else(|| summarize_args(args, repo_root));
        return (raw.to_string(), "file_read".to_string(), target, fp);
    }
    if matches!(
        lower.as_str(),
        "run_command" | "bash" | "shell" | "execute_command"
    ) {
        let cmd = args
            .get("CommandLine")
            .or_else(|| args.get("command"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let cat = if is_grep_shell_cmd(cmd) {
            "grep"
        } else {
            "other"
        };
        return (raw.to_string(), cat.to_string(), compact_str(cmd, 90), None);
    }
    (
        raw.to_string(),
        "other".to_string(),
        summarize_args(args, repo_root),
        None,
    )
}

fn score_accuracy(response_text: &str, task: &TaskSpec) -> (String, Vec<String>, Vec<String>) {
    let lower_resp = response_text.to_lowercase();
    let mut checks = task.expected_files.clone();
    for es in &task.expected_substrings {
        if !checks.contains(es) {
            checks.push(es.clone());
        }
    }
    let mut matched = Vec::new();
    let mut missing = Vec::new();
    for item in checks {
        if lower_resp.contains(&item.to_lowercase()) {
            matched.push(item);
        } else {
            missing.push(item);
        }
    }
    let acc = if missing.is_empty() { "PASS" } else { "FAIL" }.to_string();
    (acc, matched, missing)
}

fn extract_last_json_block(text: &str) -> Option<&str> {
    let mut last_block = None;
    let mut rest = text;
    while let Some(pos) = rest.find("```json") {
        let after_marker = &rest[pos + "```json".len()..];
        let body_start = match after_marker.find('\n') {
            Some(nl) => nl + 1,
            None => break,
        };
        let body = &after_marker[body_start..];
        if let Some(end) = body.find("```") {
            last_block = Some(body[..end].trim());
            rest = &body[end + 3..];
        } else {
            break;
        }
    }
    last_block
}

fn unqualified_symbol(symbol: &str) -> String {
    let trimmed = symbol.trim().trim_end_matches("()");
    let after_colon = trimmed.rsplit("::").next().unwrap_or(trimmed);
    let after_dot = after_colon.rsplit('.').next().unwrap_or(after_colon);
    after_dot.trim().to_string()
}

fn is_test_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/").to_ascii_lowercase();
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts
        .iter()
        .any(|p| matches!(*p, "tests" | "test" | "__tests__"))
    {
        return true;
    }
    let Some(file_name) = parts.last() else {
        return false;
    };
    if file_name.starts_with("test_")
        || file_name.contains(".test.")
        || file_name.contains(".spec.")
    {
        return true;
    }
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    stem.ends_with("_test")
}

fn line_window_contains(
    file_path: &Path,
    line_1based: u64,
    needles: &[&str],
) -> Result<bool, String> {
    if line_1based == 0 {
        return Ok(false);
    }
    let content = std::fs::read_to_string(file_path)
        .map_err(|e| format!("failed to read {}: {e}", file_path.display()))?;
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Ok(false);
    }
    let center = (line_1based - 1) as usize;
    let start = center.saturating_sub(3);
    let end = (center + 4).min(lines.len());
    if start >= lines.len() {
        return Ok(false);
    }
    Ok(lines[start..end]
        .iter()
        .any(|l| needles.iter().any(|n| !n.is_empty() && l.contains(n))))
}

fn safe_repo_join(repo_root: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel.trim());
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(repo_root.join(p))
}

struct DiscoveryVerification {
    accuracy: String,
    matched: Vec<String>,
    missing: Vec<String>,
    target_symbol: Option<String>,
    verified_callers: usize,
    reported_callers: usize,
    distinct_prod_files: usize,
    notes: Vec<String>,
}

fn verify_discovery_contract(response_text: &str, repo_root: &Path) -> DiscoveryVerification {
    let mut matched = Vec::new();
    let mut missing = Vec::new();
    let mut notes = Vec::new();

    let Some(json_str) = extract_last_json_block(response_text) else {
        missing.push("json_block".to_string());
        notes.push("no fenced ```json block found in response".to_string());
        return DiscoveryVerification {
            accuracy: "FAIL".to_string(),
            matched,
            missing,
            target_symbol: None,
            verified_callers: 0,
            reported_callers: 0,
            distinct_prod_files: 0,
            notes,
        };
    };

    let contract: DiscoveryContract = match serde_json::from_str(json_str) {
        Ok(c) => {
            matched.push("json_parse".to_string());
            c
        }
        Err(e) => {
            missing.push("json_parse".to_string());
            notes.push(format!("invalid JSON contract: {e}"));
            return DiscoveryVerification {
                accuracy: "FAIL".to_string(),
                matched,
                missing,
                target_symbol: None,
                verified_callers: 0,
                reported_callers: 0,
                distinct_prod_files: 0,
                notes,
            };
        }
    };

    let full_sym = contract.target_symbol.trim().to_string();
    let tail_sym = unqualified_symbol(&full_sym);
    let needles: Vec<&str> = if full_sym != tail_sym && !full_sym.is_empty() {
        vec![full_sym.as_str(), tail_sym.as_str()]
    } else {
        vec![tail_sym.as_str()]
    };

    let def_ok = if tail_sym.is_empty() {
        notes.push("empty target_symbol".to_string());
        false
    } else if let Some(def_path) = safe_repo_join(repo_root, &contract.definition.file) {
        if !def_path.is_file() {
            notes.push(format!(
                "definition file missing: {}",
                contract.definition.file
            ));
            false
        } else {
            match line_window_contains(&def_path, contract.definition.line, &needles) {
                Ok(true) => true,
                Ok(false) => {
                    notes.push(format!(
                        "symbol '{tail_sym}' not within ±3 lines of {}:{}",
                        contract.definition.file, contract.definition.line
                    ));
                    false
                }
                Err(e) => {
                    notes.push(e);
                    false
                }
            }
        }
    } else {
        notes.push(format!(
            "invalid definition path: {}",
            contract.definition.file
        ));
        false
    };
    if def_ok {
        matched.push("definition".to_string());
    } else {
        missing.push("definition".to_string());
    }

    let reported_callers = contract.production_callers.len();
    let mut verified_callers = 0usize;
    let mut distinct_prod: HashSet<String> = HashSet::new();
    let mut caller_misses = 0usize;

    for caller in &contract.production_callers {
        let Some(cpath) = safe_repo_join(repo_root, &caller.file) else {
            caller_misses += 1;
            continue;
        };
        if !cpath.is_file() {
            caller_misses += 1;
            continue;
        }
        if matches!(
            line_window_contains(&cpath, caller.line, &needles),
            Ok(true)
        ) {
            verified_callers += 1;
            if !is_test_path(&caller.file) {
                distinct_prod.insert(caller.file.replace('\\', "/"));
            }
        } else {
            caller_misses += 1;
        }
    }
    let distinct_prod_files = distinct_prod.len();
    if caller_misses > 0 {
        notes.push(format!(
            "{caller_misses}/{reported_callers} callers failed on-disk ±3 line check"
        ));
    }

    let callers_rate_ok = reported_callers > 0 && verified_callers * 5 >= reported_callers * 4;
    if callers_rate_ok {
        matched.push("caller_accuracy>=80%".to_string());
    } else {
        missing.push("caller_accuracy>=80%".to_string());
        notes.push(format!(
            "verified caller rate {verified_callers}/{reported_callers} < 80%"
        ));
    }

    if distinct_prod_files >= 3 {
        matched.push("distinct_prod_files>=3".to_string());
    } else {
        missing.push("distinct_prod_files>=3".to_string());
        notes.push(format!("distinct_prod_files={distinct_prod_files} < 3"));
    }

    let valid_test_files = contract
        .test_files
        .iter()
        .filter(|tf| safe_repo_join(repo_root, tf).is_some_and(|p| p.is_file()))
        .count();
    let test_cmd_ok = !contract.test_command.trim().is_empty();
    let tests_ok = valid_test_files >= 1 && test_cmd_ok;
    if tests_ok {
        matched.push("tests_and_command".to_string());
    } else {
        missing.push("tests_and_command".to_string());
        notes.push(format!(
            "valid_test_files={valid_test_files}, test_command_nonempty={test_cmd_ok}"
        ));
    }

    let acc = if def_ok && distinct_prod_files >= 3 && callers_rate_ok && tests_ok {
        "PASS"
    } else {
        "FAIL"
    }
    .to_string();

    DiscoveryVerification {
        accuracy: acc,
        matched,
        missing,
        target_symbol: if full_sym.is_empty() {
            None
        } else {
            Some(full_sym)
        },
        verified_callers,
        reported_callers,
        distinct_prod_files,
        notes,
    }
}

fn extract_tool_from_step(step: &Map<String, Value>) -> Option<(String, Map<String, Value>)> {
    if let Some(ti) = step.get("tool_info").and_then(Value::as_object) {
        let name = ti
            .get("name")
            .or_else(|| step.get("tool_name"))
            .or_else(|| step.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !name.is_empty() {
            let raw_args = ti
                .get("parameters")
                .or_else(|| ti.get("arguments"))
                .or_else(|| ti.get("args"))
                .or_else(|| ti.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            let args = parse_json_if_str(raw_args)
                .as_object()
                .cloned()
                .unwrap_or_default();
            return Some((name.to_string(), args));
        }
    }
    if let Some(tc) = step
        .get("tool_call")
        .or_else(|| step.get("toolCall"))
        .and_then(Value::as_object)
    {
        let name = tc
            .get("name")
            .or_else(|| tc.get("tool_name"))
            .or_else(|| tc.get("toolName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !name.is_empty() {
            let raw_args = tc
                .get("parameters")
                .or_else(|| tc.get("arguments"))
                .or_else(|| tc.get("args"))
                .or_else(|| tc.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            let args = parse_json_if_str(raw_args)
                .as_object()
                .cloned()
                .unwrap_or_default();
            return Some((name.to_string(), args));
        }
    }
    let step_type = step
        .get("step_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        step_type.as_str(),
        "tool" | "tool_call" | "tool_use" | "function_call"
    ) || step.contains_key("tool_name")
    {
        let name = step
            .get("tool_name")
            .or_else(|| step.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !name.is_empty() {
            let raw_args = step
                .get("parameters")
                .or_else(|| step.get("tool_input"))
                .or_else(|| step.get("arguments"))
                .or_else(|| step.get("args"))
                .or_else(|| step.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            let args = parse_json_if_str(raw_args)
                .as_object()
                .cloned()
                .unwrap_or_default();
            return Some((name.to_string(), args));
        }
    }
    None
}

fn record_tool(
    res: &mut ArmResult,
    unique_files: &mut Vec<String>,
    unique_set: &mut HashSet<String>,
    name: &str,
    args: &Map<String, Value>,
    repo_root: &Path,
) {
    let (display, cat, target, fp) = classify_tool_call(name, args, repo_root);
    let step = res.trace.len() + 1;
    res.trace.push(TraceEntry {
        step,
        tool: display,
        category: cat.clone(),
        target,
    });
    res.tool_calls_total += 1;
    match cat.as_str() {
        "setu" => {
            res.setu_calls += 1;
            res.setu_tool_seen_in_trace = true;
        }
        "grep" => res.grep_or_rg_calls += 1,
        "file_read" => {
            res.file_read_calls += 1;
            if let Some(file) = fp
                && unique_set.insert(file.clone())
            {
                unique_files.push(file);
            }
        }
        _ => res.other_calls += 1,
    }
}

fn parse_agy_stream(stdout_text: &str, repo_root: &Path, res: &mut ArmResult) -> String {
    let mut chunks = Vec::new();
    let mut final_response = String::new();
    let mut seen_tools: HashSet<String> = HashSet::new();
    let mut unique_files = Vec::new();
    let mut unique_set = HashSet::new();

    for line in stdout_text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(evt) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        match evt.get("event").and_then(Value::as_str).unwrap_or("") {
            "init" => {
                if let Some(tools) = evt
                    .get("init")
                    .and_then(|i| i.get("tools"))
                    .and_then(Value::as_array)
                {
                    res.builtin_tools_count = tools.len();
                }
                if let Some(cid) = evt.get("conversation_id").and_then(Value::as_str)
                    && !cid.is_empty()
                {
                    res.conversation_id = cid.to_string();
                }
            }
            "step_update" => {
                let Some(step) = evt.get("step_update").and_then(Value::as_object) else {
                    continue;
                };
                let step_idx = step
                    .get("step_index")
                    .map(val_to_inline)
                    .unwrap_or_default();
                let state = step
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_uppercase();
                let step_type = step.get("step_type").and_then(Value::as_str).unwrap_or("");
                if let Some(delta) = step.get("text_delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    chunks.push(delta.to_string());
                }
                if let Some((name, args)) = extract_tool_from_step(step) {
                    let dedup_key = format!(
                        "{step_idx}|{name}|{}",
                        serde_json::to_string(&args).unwrap_or_default()
                    );
                    if seen_tools.insert(dedup_key) {
                        record_tool(
                            res,
                            &mut unique_files,
                            &mut unique_set,
                            &name,
                            &args,
                            repo_root,
                        );
                    }
                }
                if step_type == "agent_response" && state == "DONE" {
                    res.num_turns += 1;
                }
            }
            "result" => {
                let Some(result_obj) = evt.get("result").and_then(Value::as_object) else {
                    continue;
                };
                res.status = result_obj
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("SUCCESS")
                    .to_string();
                if let Some(resp) = result_obj.get("response").and_then(Value::as_str) {
                    final_response = resp.to_string();
                }
                if let Some(turns) = result_obj.get("num_turns").and_then(Value::as_u64) {
                    res.num_turns = turns;
                }
                if let Some(cid) = result_obj.get("conversation_id").and_then(Value::as_str)
                    && !cid.is_empty()
                {
                    res.conversation_id = cid.to_string();
                }
                if let Some(usage) = result_obj.get("usage").and_then(Value::as_object) {
                    res.input_tokens = usage
                        .get("input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    res.output_tokens = usage
                        .get("output_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    res.thinking_tokens = usage
                        .get("thinking_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    res.cache_read_tokens = usage
                        .get("cache_read_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    res.total_tokens = usage
                        .get("total_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(res.input_tokens + res.output_tokens);
                }
            }
            _ => {}
        }
    }

    res.unique_files_read = unique_files.len();
    res.unique_files_list = unique_files;
    if final_response.is_empty() {
        chunks.join("")
    } else {
        final_response
    }
}

fn parse_opencode_stream(stdout_text: &str, repo_root: &Path, res: &mut ArmResult) -> String {
    let mut chunks = Vec::new();
    let mut unique_files = Vec::new();
    let mut unique_set = HashSet::new();

    for line in stdout_text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(evt) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let evt_type = evt
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let part = evt.get("part").and_then(Value::as_object);
        match evt_type.as_str() {
            "text" => {
                let txt = part
                    .and_then(|p| p.get("text"))
                    .or_else(|| evt.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !txt.is_empty() {
                    chunks.push(txt.to_string());
                }
            }
            "tool_use" => {
                let tool_name = part
                    .and_then(|p| p.get("tool"))
                    .or_else(|| evt.get("tool"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let raw_args = part
                    .and_then(|p| p.get("state"))
                    .and_then(Value::as_object)
                    .and_then(|s| s.get("input"))
                    .or_else(|| part.and_then(|p| p.get("input")))
                    .cloned()
                    .unwrap_or(Value::Null);
                let args = parse_json_if_str(raw_args)
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                if !tool_name.is_empty() {
                    record_tool(
                        res,
                        &mut unique_files,
                        &mut unique_set,
                        tool_name,
                        &args,
                        repo_root,
                    );
                }
            }
            "step_finish" | "result" => {
                res.num_turns += 1;
                if let Some(tokens) = part
                    .and_then(|p| p.get("tokens"))
                    .or_else(|| evt.get("tokens"))
                    .and_then(Value::as_object)
                {
                    let inp = tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
                    let out = tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
                    let reasoning = tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
                    let cache_read = tokens
                        .get("cache")
                        .and_then(Value::as_object)
                        .and_then(|c| c.get("read"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    res.input_tokens += inp;
                    res.output_tokens += out;
                    res.thinking_tokens += reasoning;
                    res.cache_read_tokens += cache_read;
                    res.total_tokens += inp + out;
                }
            }
            _ => {}
        }
    }

    res.status = "SUCCESS".to_string();
    res.unique_files_read = unique_files.len();
    res.unique_files_list = unique_files;
    chunks.join("")
}

fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> Result<Option<(i32, String, String)>, String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn command: {e}"))?;

    let mut out_handle = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = s.read_to_string(&mut buf);
            buf
        })
    });
    let mut err_handle = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = s.read_to_string(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait failed: {e}"));
            }
        }
    };

    let stdout = out_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = err_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(status.map(|st| (st.code().unwrap_or(-1), stdout, stderr)))
}

fn build_harness_cmd(
    harness: &str,
    prompt: &str,
    repo_path: &Path,
    model: Option<&str>,
    print_timeout: u64,
    resume_conversation: Option<&str>,
) -> Command {
    if harness == "agy" {
        let mut cmd = Command::new("agy");
        cmd.args([
            "-p",
            prompt,
            "--output-format",
            "stream-json",
            "--dangerously-skip-permissions",
            "--no-server",
            "--print-timeout",
            &format!("{print_timeout}s"),
        ]);
        if let Some(cid) = resume_conversation
            && !cid.is_empty()
        {
            cmd.args(["--conversation", cid]);
        }
        if let Some(m) = model {
            cmd.args(["--model", m]);
        }
        cmd.current_dir(repo_path);
        cmd
    } else {
        let mut cmd = Command::new("opencode");
        cmd.args(["run", "--format", "json", "--auto"]);
        if let Some(m) = model {
            cmd.args(["--model", m]);
        }
        cmd.arg(prompt).current_dir(repo_path);
        cmd
    }
}

fn prewarm_setu_cache(
    binary_path: &Path,
    repo_path: &Path,
    cache_dir: &Path,
) -> Result<f64, String> {
    let t0 = Instant::now();
    let mut client = McpClient::spawn(binary_path, repo_path, cache_dir, 30)?;
    client.initialize("setu-tier2-prewarm")?;
    let _ = client.call_tool("get_repo_map", &serde_json::json!({ "max_tokens": 256 }))?;
    client.close();
    Ok(round2(t0.elapsed().as_secs_f64()))
}

fn run_calibration_probe(
    harness: &str,
    enable_setu: bool,
    repo_path: &Path,
    binary_path: &Path,
    cache_dir: &Path,
    model: Option<&str>,
    print_timeout: u64,
) -> Result<f64, String> {
    let _guard = ArmEnvGuard::enter(harness, repo_path, enable_setu, binary_path, cache_dir)?;
    let mut cmd = build_harness_cmd(harness, NOOP_PROMPT, repo_path, model, print_timeout, None);
    let t0 = Instant::now();
    let _ = run_command_with_timeout(&mut cmd, Duration::from_secs(print_timeout + 30))?;
    Ok(round2(t0.elapsed().as_secs_f64()))
}

#[allow(clippy::too_many_arguments)]
fn run_arm(
    harness: &str,
    arm: &str,
    enable_setu: bool,
    task: &TaskSpec,
    repo_path: &Path,
    binary_path: &Path,
    cache_dir: &Path,
    model: Option<&str>,
    print_timeout: u64,
    init_baseline_s: f64,
) -> ArmResult {
    let mut res = ArmResult {
        arm: arm.to_string(),
        task_id: task.id.clone(),
        repo_id: task.repo_id.clone(),
        status: "ERROR".to_string(),
        accuracy: "FAIL".to_string(),
        matched_checks: Vec::new(),
        missing_checks: Vec::new(),
        input_tokens: 0,
        output_tokens: 0,
        thinking_tokens: 0,
        cache_read_tokens: 0,
        total_tokens: 0,
        num_turns: 0,
        tool_calls_total: 0,
        setu_calls: 0,
        grep_or_rg_calls: 0,
        file_read_calls: 0,
        other_calls: 0,
        schema_reads: 0,
        unique_files_read: 0,
        unique_files_list: Vec::new(),
        target_symbol: None,
        verified_callers: None,
        reported_callers: None,
        distinct_prod_files: None,
        contract_notes: Vec::new(),
        init_baseline_s: round2(init_baseline_s),
        raw_duration_s: 0.0,
        net_task_s: 0.0,
        conversation_id: String::new(),
        builtin_tools_count: 0,
        setu_mcp_configured: enable_setu,
        setu_tool_seen_in_trace: false,
        trace: Vec::new(),
        response_preview: String::new(),
        error: String::new(),
    };

    let _guard = match ArmEnvGuard::enter(harness, repo_path, enable_setu, binary_path, cache_dir) {
        Ok(g) => g,
        Err(e) => {
            res.error = e;
            return res;
        }
    };

    let mut cmd = build_harness_cmd(harness, &task.prompt, repo_path, model, print_timeout, None);
    let t0 = Instant::now();
    let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(print_timeout + 30));
    let raw_s = t0.elapsed().as_secs_f64();
    res.raw_duration_s = round2(raw_s);
    res.net_task_s = round2((raw_s - init_baseline_s).max(0.0));

    let (code, stdout, stderr) = match outcome {
        Ok(Some(triple)) => triple,
        Ok(None) => {
            res.status = "TIMEOUT".to_string();
            res.error = format!("exceeded {}s wall-clock timeout", print_timeout + 30);
            return res;
        }
        Err(e) => {
            res.error = e;
            return res;
        }
    };

    let response_text = if harness == "agy" {
        parse_agy_stream(&stdout, repo_path, &mut res)
    } else {
        parse_opencode_stream(&stdout, repo_path, &mut res)
    };

    if code != 0 && res.status != "SUCCESS" {
        res.status = format!("EXIT_{code}");
        let msg = if stderr.trim().is_empty() {
            &stdout
        } else {
            &stderr
        };
        res.error = compact_str(msg, 300);
    }

    res.schema_reads = count_schema_reads(&res.trace);
    res.response_preview = compact_str(&response_text, 400);
    if task.mode.as_deref() == Some("discovery_contract") {
        let v = verify_discovery_contract(&response_text, repo_path);
        res.accuracy = v.accuracy;
        res.matched_checks = v.matched;
        res.missing_checks = v.missing;
        res.target_symbol = v.target_symbol;
        res.verified_callers = Some(v.verified_callers);
        res.reported_callers = Some(v.reported_callers);
        res.distinct_prod_files = Some(v.distinct_prod_files);
        res.contract_notes = v.notes;
    } else {
        let (acc, matched, missing) = score_accuracy(&response_text, task);
        res.accuracy = acc;
        res.matched_checks = matched;
        res.missing_checks = missing;
    }
    res
}

fn fmt_delta(a: u64, b: u64) -> String {
    if a == 0 {
        return "n/a".to_string();
    }
    let pct = ((b as f64 - a as f64) / a as f64) * 100.0;
    let sign = if pct > 0.0 { "+" } else { "" };
    format!("{sign}{pct:.1}%")
}

fn render_trace_column(trace: &[TraceEntry], max_rows: usize) -> Vec<String> {
    if trace.is_empty() {
        return vec!["(no tool calls)".to_string()];
    }
    let mut lines: Vec<String> = trace
        .iter()
        .take(max_rows)
        .map(|t| {
            if t.target.is_empty() {
                format!("{}. `{}`", t.step, t.tool)
            } else {
                format!("{}. `{}` ({})", t.step, t.tool, t.target)
            }
        })
        .collect();
    if trace.len() > max_rows {
        lines.push(format!("... (+{} more)", trace.len() - max_rows));
    }
    lines
}

fn build_observations(results: &[TaskResult]) -> Vec<String> {
    let mut obs = Vec::new();
    for tr in results {
        let (a, b) = (&tr.arm_a, &tr.arm_b);
        if b.setu_calls == 0 {
            obs.push(format!(
                "- **{}**: Model made zero Setu calls in Arm B (`setu_calls=0`) despite MCP config \
                 and `AGENTS.md` routing rule.",
                tr.task_id
            ));
        }
        if a.total_tokens > 0 && b.total_tokens > a.total_tokens {
            obs.push(format!(
                "- **{}**: Arm B used MORE tokens than Arm A ({} vs {}, {}); MCP schema/routing \
                 overhead or extra turns outweighed savings.",
                tr.task_id,
                b.total_tokens,
                a.total_tokens,
                fmt_delta(a.total_tokens, b.total_tokens)
            ));
        } else if a.total_tokens > 0 && b.total_tokens < a.total_tokens {
            obs.push(format!(
                "- **{}**: Arm B reduced total tokens ({} vs {}, {}) with {} Setu call(s).",
                tr.task_id,
                b.total_tokens,
                a.total_tokens,
                fmt_delta(a.total_tokens, b.total_tokens),
                b.setu_calls
            ));
        }
        if a.accuracy != b.accuracy {
            obs.push(format!(
                "- **{}**: Accuracy diverged — Arm A `{}` vs Arm B `{}`.",
                tr.task_id, a.accuracy, b.accuracy
            ));
        } else if a.accuracy == "FAIL" {
            obs.push(format!(
                "- **{}**: Both arms missed checks (A missing: {:?}; B missing: {:?}).",
                tr.task_id, a.missing_checks, b.missing_checks
            ));
        }
    }
    if obs.is_empty() {
        obs.push("- Both arms performed identically on all measured checks.".to_string());
    }
    obs
}

fn render_markdown(report: &Tier2Report) -> String {
    let mut lines = vec![
        "# Tier 2 Live Agent A/B Benchmark Report".to_string(),
        String::new(),
        format!("- Harness: `{}`", report.harness),
        format!("- Model: `{}`", report.model),
        format!("- Binary: `{}`", report.binary),
        format!("- Per-arm timeout: `{}s`", report.print_timeout_seconds),
        format!("- Timestamp (UTC): `{}`", report.timestamp_utc),
        String::new(),
        "## Init-Time Calibration Baselines".to_string(),
        String::new(),
        "| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |".to_string(),
        "| --- | ---: | ---: | ---: |".to_string(),
    ];
    for (repo_id, cal) in &report.calibrations {
        lines.push(format!(
            "| `{repo_id}` | {:.2} | {:.2} | {:.2} |",
            cal.arm_a_init_s, cal.arm_b_prewarm_s, cal.arm_b_init_s
        ));
    }

    lines.extend([
        String::new(),
        "## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)".to_string(),
        String::new(),
        "| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | \
         Turns | Files Read | Input | Output | Thinking | Cache Read |"
            .to_string(),
        "| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
            .to_string(),
    ]);

    let (mut tot_a_tok, mut tot_b_tok) = (0u64, 0u64);
    let (mut tot_a_tools, mut tot_b_tools, mut tot_b_setu) = (0usize, 0usize, 0usize);
    let (mut tot_a_raw, mut tot_b_raw) = (0.0f64, 0.0f64);
    let (mut tot_a_net, mut tot_b_net) = (0.0f64, 0.0f64);
    let (mut tot_a_turns, mut tot_b_turns) = (0u64, 0u64);
    let (mut tot_a_files, mut tot_b_files) = (0usize, 0usize);
    let (mut pass_a, mut pass_b) = (0usize, 0usize);

    for tr in &report.results {
        let (a, b) = (&tr.arm_a, &tr.arm_b);
        let delta = fmt_delta(a.total_tokens, b.total_tokens);
        lines.push(format!(
            "| `{}` | `{}` | A (Base) | {} | {} | - | {} | {} | {:.2} | {:.2} | {} | {} | {} | {} | {} | {} |",
            tr.task_id, tr.category, a.accuracy, a.total_tokens, a.tool_calls_total, a.setu_calls,
            a.raw_duration_s, a.net_task_s, a.num_turns, a.unique_files_read,
            a.input_tokens, a.output_tokens, a.thinking_tokens, a.cache_read_tokens
        ));
        lines.push(format!(
            "| `{}` | `{}` | B (+Setu) | {} | {} | {} | {} | {} | {:.2} | {:.2} | {} | {} | {} | {} | {} | {} |",
            tr.task_id, tr.category, b.accuracy, b.total_tokens, delta, b.tool_calls_total, b.setu_calls,
            b.raw_duration_s, b.net_task_s, b.num_turns, b.unique_files_read,
            b.input_tokens, b.output_tokens, b.thinking_tokens, b.cache_read_tokens
        ));
        tot_a_tok += a.total_tokens;
        tot_b_tok += b.total_tokens;
        tot_a_tools += a.tool_calls_total;
        tot_b_tools += b.tool_calls_total;
        tot_b_setu += b.setu_calls;
        tot_a_raw += a.raw_duration_s;
        tot_b_raw += b.raw_duration_s;
        tot_a_net += a.net_task_s;
        tot_b_net += b.net_task_s;
        tot_a_turns += a.num_turns;
        tot_b_turns += b.num_turns;
        tot_a_files += a.unique_files_read;
        tot_b_files += b.unique_files_read;
        if a.accuracy == "PASS" {
            pass_a += 1;
        }
        if b.accuracy == "PASS" {
            pass_b += 1;
        }
    }
    let n = report.results.len();
    lines.push(format!(
        "| **TOTAL** | all | A (Base) | {pass_a}/{n} | **{tot_a_tok}** | - | {tot_a_tools} | 0 | \
         {tot_a_raw:.2} | {tot_a_net:.2} | {tot_a_turns} | {tot_a_files} | - | - | - | - |"
    ));
    lines.push(format!(
        "| **TOTAL** | all | B (+Setu) | {pass_b}/{n} | **{tot_b_tok}** | **{}** | {tot_b_tools} | \
         {tot_b_setu} | {tot_b_raw:.2} | {tot_b_net:.2} | {tot_b_turns} | {tot_b_files} | - | - | - | - |",
        fmt_delta(tot_a_tok, tot_b_tok)
    ));

    let has_discovery = report
        .results
        .iter()
        .any(|tr| tr.arm_a.verified_callers.is_some() || tr.arm_b.verified_callers.is_some());
    if has_discovery {
        lines.extend([
            String::new(),
            "## Discovery Contract Summary".to_string(),
            String::new(),
            "| Task | Repo | Arm | Contract | Target Symbol | Verified/Reported Callers | \
             Distinct Prod Files | Schema Reads | Notes |"
                .to_string(),
            "| --- | --- | --- | :---: | --- | ---: | ---: | ---: | --- |".to_string(),
        ]);
        for tr in &report.results {
            for (label, arm) in [("A (Base)", &tr.arm_a), ("B (+Setu)", &tr.arm_b)] {
                let sym = arm.target_symbol.as_deref().unwrap_or("-");
                let vc = arm.verified_callers.unwrap_or(0);
                let rc = arm.reported_callers.unwrap_or(0);
                let dpf = arm.distinct_prod_files.unwrap_or(0);
                let notes = if arm.contract_notes.is_empty() {
                    "ok".to_string()
                } else {
                    arm.contract_notes.join("; ").replace('|', "\\|")
                };
                lines.push(format!(
                    "| `{}` | `{}` | {label} | {} | `{sym}` | {vc}/{rc} | {dpf} | {} | {notes} |",
                    tr.task_id, tr.repo_id, arm.accuracy, arm.schema_reads
                ));
            }
        }
    }

    lines.extend([
        String::new(),
        "## Side-by-Side Tool Traces".to_string(),
        String::new(),
    ]);
    for tr in &report.results {
        lines.push(format!(
            "### `{}` (`{}` · `{}`)",
            tr.task_id, tr.repo_id, tr.category
        ));
        lines.push(String::new());
        lines.push("| Step | Arm A (Baseline) | Arm B (+ Setu) |".to_string());
        lines.push("| ---: | --- | --- |".to_string());
        let col_a = render_trace_column(&tr.arm_a.trace, 20);
        let col_b = render_trace_column(&tr.arm_b.trace, 20);
        let rows = col_a.len().max(col_b.len());
        for i in 0..rows {
            let ca = col_a
                .get(i)
                .map(|s| s.replace('|', "\\|"))
                .unwrap_or_default();
            let cb = col_b
                .get(i)
                .map(|s| s.replace('|', "\\|"))
                .unwrap_or_default();
            lines.push(format!("| {} | {ca} | {cb} |", i + 1));
        }
        lines.push(String::new());
    }

    lines.extend(["## Honest Observations".to_string(), String::new()]);
    lines.extend(build_observations(&report.results));
    lines.push(String::new());
    lines.join("\n")
}

pub(crate) fn run(raw_args: &[String]) -> u8 {
    let args = match parse_args(raw_args) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    let root = repo_root();
    let binary_path = resolve_path(&root, &args.binary);
    let binary_path = binary_path.canonicalize().unwrap_or(binary_path);
    if !binary_path.is_file() {
        eprintln!("error: setu binary not found at {}", binary_path.display());
        return 1;
    }

    let manifest = match load_manifest(&root) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let repo_map: HashMap<String, PathBuf> = manifest
        .repos
        .into_iter()
        .map(|r| {
            let p = root.join(&r.path);
            let p = p.canonicalize().unwrap_or(p);
            (r.id, p)
        })
        .collect();

    if args.multi_turn {
        return run_multi_turn(&args, &root, &binary_path, &repo_map);
    }

    let tasks_path = resolve_path(&root, &args.tasks_file);
    let tasks_text = match std::fs::read_to_string(&tasks_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: failed to read {}: {e}", tasks_path.display());
            return 1;
        }
    };
    let tasks_file: TasksFile = match serde_json::from_str(&tasks_text) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: failed to parse {}: {e}", tasks_path.display());
            return 1;
        }
    };

    let selected: Vec<&TaskSpec> = if args.tasks.trim().eq_ignore_ascii_case("all") {
        tasks_file.tasks.iter().collect()
    } else {
        let wanted: HashSet<&str> = args
            .tasks
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        tasks_file
            .tasks
            .iter()
            .filter(|t| wanted.contains(t.id.as_str()))
            .collect()
    };
    if selected.is_empty() {
        eprintln!("error: no matching tasks for --tasks {}", args.tasks);
        return 1;
    }

    let out_dir = resolve_path(&root, &args.out_dir);
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("error: failed to create {}: {e}", out_dir.display());
        return 1;
    }

    // Per-repo shared pre-warmed cache dirs (dropped automatically on return).
    let mut cache_dirs: HashMap<String, TempDir> = HashMap::new();
    let mut calibrations: BTreeMap<String, RepoCalibration> = BTreeMap::new();

    for task in &selected {
        if calibrations.contains_key(&task.repo_id) {
            continue;
        }
        let Some(repo_path) = repo_map.get(&task.repo_id) else {
            eprintln!("error: repo '{}' not in bench/repos.json", task.repo_id);
            return 1;
        };
        if !repo_path.is_dir() {
            eprintln!(
                "error: repo '{}' missing at {}",
                task.repo_id,
                repo_path.display()
            );
            return 1;
        }
        let cache = match TempDir::new(&format!("setu_tier2_cache_{}", task.repo_id)) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: failed to create temp cache: {e}");
                return 1;
            }
        };

        println!("\n[cal:{}] Measuring Arm A init baseline...", task.repo_id);
        let arm_a_init_s = match run_calibration_probe(
            &args.harness,
            false,
            repo_path,
            &binary_path,
            cache.path(),
            args.model.as_deref(),
            args.print_timeout,
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: Arm A calibration failed for {}: {e}", task.repo_id);
                return 1;
            }
        };

        println!("[cal:{}] Pre-warming Setu cache for Arm B...", task.repo_id);
        let arm_b_prewarm_s = match prewarm_setu_cache(&binary_path, repo_path, cache.path()) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: Setu pre-warm failed for {}: {e}", task.repo_id);
                return 1;
            }
        };

        println!(
            "[cal:{}] Measuring Arm B warm init baseline...",
            task.repo_id
        );
        let arm_b_init_s = match run_calibration_probe(
            &args.harness,
            true,
            repo_path,
            &binary_path,
            cache.path(),
            args.model.as_deref(),
            args.print_timeout,
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: Arm B calibration failed for {}: {e}", task.repo_id);
                return 1;
            }
        };
        println!(
            "  -> {} init baselines: arm_a_init_s={arm_a_init_s:.2}s \
             arm_b_prewarm_s={arm_b_prewarm_s:.2}s arm_b_init_s={arm_b_init_s:.2}s",
            task.repo_id
        );

        calibrations.insert(
            task.repo_id.clone(),
            RepoCalibration {
                arm_a_init_s,
                arm_b_prewarm_s,
                arm_b_init_s,
            },
        );
        cache_dirs.insert(task.repo_id.clone(), cache);
    }

    let mut results = Vec::with_capacity(selected.len());
    for task in selected {
        let Some(repo_path) = repo_map.get(&task.repo_id) else {
            return 1;
        };
        let Some(cal) = calibrations.get(&task.repo_id) else {
            return 1;
        };
        let Some(cache) = cache_dirs.get(&task.repo_id) else {
            return 1;
        };

        println!(
            "\n[{}] Running Arm A (Baseline) on {}...",
            task.id, task.repo_id
        );
        let arm_a = run_arm(
            &args.harness,
            "A",
            false,
            task,
            repo_path,
            &binary_path,
            cache.path(),
            args.model.as_deref(),
            args.print_timeout,
            cal.arm_a_init_s,
        );
        println!(
            "  -> Arm A: status={} acc={} tokens={} turns={} tools={} setu={} raw={:.2}s net={:.2}s",
            arm_a.status,
            arm_a.accuracy,
            arm_a.total_tokens,
            arm_a.num_turns,
            arm_a.tool_calls_total,
            arm_a.setu_calls,
            arm_a.raw_duration_s,
            arm_a.net_task_s
        );

        println!(
            "[{}] Running Arm B (+ Setu) on {}...",
            task.id, task.repo_id
        );
        let arm_b = run_arm(
            &args.harness,
            "B",
            true,
            task,
            repo_path,
            &binary_path,
            cache.path(),
            args.model.as_deref(),
            args.print_timeout,
            cal.arm_b_init_s,
        );
        println!(
            "  -> Arm B: status={} acc={} tokens={} turns={} tools={} setu={} raw={:.2}s net={:.2}s",
            arm_b.status,
            arm_b.accuracy,
            arm_b.total_tokens,
            arm_b.num_turns,
            arm_b.tool_calls_total,
            arm_b.setu_calls,
            arm_b.raw_duration_s,
            arm_b.net_task_s
        );

        results.push(TaskResult {
            task_id: task.id.clone(),
            category: task.category.clone(),
            repo_id: task.repo_id.clone(),
            arm_a,
            arm_b,
        });
    }

    let report = Tier2Report {
        suite: tasks_file.suite,
        harness: args.harness,
        model: args.model.unwrap_or_else(|| "cli-default".to_string()),
        binary: binary_path.display().to_string(),
        print_timeout_seconds: args.print_timeout,
        timestamp_utc: utc_timestamp(),
        calibrations,
        results,
    };

    let file_prefix = if args.out_prefix.ends_with("_latest") {
        args.out_prefix.clone()
    } else {
        format!("{}_latest", args.out_prefix)
    };
    let json_path = out_dir.join(format!("{file_prefix}.json"));
    let md_path = out_dir.join(format!("{file_prefix}.md"));
    let json_text = match serde_json::to_string_pretty(&report) {
        Ok(mut t) => {
            t.push('\n');
            t
        }
        Err(e) => {
            eprintln!("error: failed to serialize report: {e}");
            return 1;
        }
    };
    if let Err(e) = std::fs::write(&json_path, json_text) {
        eprintln!("error: failed to write {}: {e}", json_path.display());
        return 1;
    }
    if let Err(e) = std::fs::write(&md_path, render_markdown(&report)) {
        eprintln!("error: failed to write {}: {e}", md_path.display());
        return 1;
    }

    println!("\n=== Tier 2 Live A/B Summary ===");
    for tr in &report.results {
        let (a, b) = (&tr.arm_a, &tr.arm_b);
        println!(
            "  {}: A[{} {} tok, {}t, {} calls, raw={:.2}s net={:.2}s] vs \
             B[{} {} tok ({}), {}t, {} calls ({} setu), raw={:.2}s net={:.2}s]",
            tr.task_id,
            a.accuracy,
            a.total_tokens,
            a.num_turns,
            a.tool_calls_total,
            a.raw_duration_s,
            a.net_task_s,
            b.accuracy,
            b.total_tokens,
            fmt_delta(a.total_tokens, b.total_tokens),
            b.num_turns,
            b.tool_calls_total,
            b.setu_calls,
            b.raw_duration_s,
            b.net_task_s,
        );
    }
    println!(
        "\nWrote:\n  - {}\n  - {}",
        json_path.display(),
        md_path.display()
    );
    0
}

#[derive(Debug, Serialize)]
struct MultiTurnStep {
    turn: usize,
    arm: String,
    status: String,
    input_tokens: u64,
    output_tokens: u64,
    thinking_tokens: u64,
    cache_read_tokens: u64,
    total_tokens: u64,
    tool_calls_total: usize,
    setu_calls: usize,
    schema_reads: usize,
    raw_duration_s: f64,
    conversation_id: String,
    response_preview: String,
}

#[derive(Debug, Serialize)]
struct MultiTurnReport {
    suite: String,
    harness: String,
    repo_id: String,
    model: String,
    binary: String,
    timestamp_utc: String,
    arm_a: Vec<MultiTurnStep>,
    arm_b: Vec<MultiTurnStep>,
}

const MULTI_TURN_PROMPTS: &[&str] = &[
    "Locate `hash_content` (relative file path, 1-based line, and signature). Be concise and do not modify files.",
    "Now list every call site of `hash_content` in `src/workspace.rs` with enclosing function name and 1-based line number. Be concise and do not modify files.",
    "Finally, locate `tool_definitions` (relative file path and 1-based line) and list the 3 MCP tool names it defines. Be concise and do not modify files.",
];

fn count_schema_reads(trace: &[TraceEntry]) -> usize {
    trace
        .iter()
        .filter(|t| t.category == "file_read" && t.target.contains("/mcp/setu/"))
        .count()
}

fn run_multi_turn_arm(
    arm: &str,
    enable_setu: bool,
    repo_path: &Path,
    binary_path: &Path,
    cache_dir: &Path,
    model: Option<&str>,
    print_timeout: u64,
) -> Result<Vec<MultiTurnStep>, String> {
    let _guard = ArmEnvGuard::enter("agy", repo_path, enable_setu, binary_path, cache_dir)?;
    let mut steps = Vec::with_capacity(MULTI_TURN_PROMPTS.len());
    let mut conv_id: Option<String> = None;

    for (idx, prompt) in MULTI_TURN_PROMPTS.iter().enumerate() {
        let mut res = ArmResult {
            arm: arm.to_string(),
            task_id: format!("multiturn_{}", idx + 1),
            repo_id: "setu".to_string(),
            status: "ERROR".to_string(),
            accuracy: "N/A".to_string(),
            matched_checks: Vec::new(),
            missing_checks: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            thinking_tokens: 0,
            cache_read_tokens: 0,
            total_tokens: 0,
            num_turns: 0,
            tool_calls_total: 0,
            setu_calls: 0,
            grep_or_rg_calls: 0,
            file_read_calls: 0,
            other_calls: 0,
            schema_reads: 0,
            unique_files_read: 0,
            unique_files_list: Vec::new(),
            target_symbol: None,
            verified_callers: None,
            reported_callers: None,
            distinct_prod_files: None,
            contract_notes: Vec::new(),
            init_baseline_s: 0.0,
            raw_duration_s: 0.0,
            net_task_s: 0.0,
            conversation_id: String::new(),
            builtin_tools_count: 0,
            setu_mcp_configured: enable_setu,
            setu_tool_seen_in_trace: false,
            trace: Vec::new(),
            response_preview: String::new(),
            error: String::new(),
        };

        let mut cmd = build_harness_cmd(
            "agy",
            prompt,
            repo_path,
            model,
            print_timeout,
            conv_id.as_deref(),
        );
        let t0 = Instant::now();
        let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(print_timeout + 30))?;
        let raw_s = round2(t0.elapsed().as_secs_f64());

        let (code, stdout, stderr) = match outcome {
            Some(triple) => triple,
            None => return Err(format!("multi-turn {arm} turn {} timed out", idx + 1)),
        };
        let response_text = parse_agy_stream(&stdout, repo_path, &mut res);
        if code != 0 && res.status != "SUCCESS" {
            let msg = if stderr.trim().is_empty() {
                &stdout
            } else {
                &stderr
            };
            res.error = compact_str(msg, 300);
        }
        if !res.conversation_id.is_empty() {
            conv_id = Some(res.conversation_id.clone());
        }
        let schema_reads = count_schema_reads(&res.trace);
        println!(
            "  [multi-turn {arm} t{}] status={} tok={} (in={} out={} cache={}) tools={} \
             setu={} schema={} raw={:.2}s",
            idx + 1,
            res.status,
            res.total_tokens,
            res.input_tokens,
            res.output_tokens,
            res.cache_read_tokens,
            res.tool_calls_total,
            res.setu_calls,
            schema_reads,
            raw_s
        );
        steps.push(MultiTurnStep {
            turn: idx + 1,
            arm: arm.to_string(),
            status: res.status,
            input_tokens: res.input_tokens,
            output_tokens: res.output_tokens,
            thinking_tokens: res.thinking_tokens,
            cache_read_tokens: res.cache_read_tokens,
            total_tokens: res.total_tokens,
            tool_calls_total: res.tool_calls_total,
            setu_calls: res.setu_calls,
            schema_reads,
            raw_duration_s: raw_s,
            conversation_id: res.conversation_id,
            response_preview: compact_str(&response_text, 240),
        });
    }
    Ok(steps)
}

fn run_multi_turn(
    args: &Tier2Args,
    root: &Path,
    binary_path: &Path,
    repo_map: &HashMap<String, PathBuf>,
) -> u8 {
    if args.harness != "agy" {
        eprintln!("error: --multi-turn is currently only supported with --harness agy");
        return 2;
    }
    let Some(repo_path) = repo_map.get("setu") else {
        eprintln!("error: repo 'setu' not found in bench/repos.json");
        return 1;
    };
    let cache = match TempDir::new("setu_tier2_multiturn_setu") {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: failed to create temp cache: {e}");
            return 1;
        }
    };
    println!("\n[multi-turn] Pre-warming Setu cache for setu...");
    if let Err(e) = prewarm_setu_cache(binary_path, repo_path, cache.path()) {
        eprintln!("error: prewarm failed: {e}");
        return 1;
    }
    println!("[multi-turn] Running Arm A (3 sequential prompts, 1 session)...");
    let arm_a = match run_multi_turn_arm(
        "A",
        false,
        repo_path,
        binary_path,
        cache.path(),
        args.model.as_deref(),
        args.print_timeout,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    println!("[multi-turn] Running Arm B (+Setu, 3 sequential prompts, 1 session)...");
    let arm_b = match run_multi_turn_arm(
        "B",
        true,
        repo_path,
        binary_path,
        cache.path(),
        args.model.as_deref(),
        args.print_timeout,
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    let sum_a: u64 = arm_a.iter().map(|s| s.total_tokens).sum();
    let sum_b: u64 = arm_b.iter().map(|s| s.total_tokens).sum();
    println!(
        "\n=== Multi-Turn Summary (setu, 3 turns) ===\n  Arm A total: {sum_a} tok\n  \
         Arm B total: {sum_b} tok ({})",
        fmt_delta(sum_a, sum_b)
    );

    let out_dir = resolve_path(root, &args.out_dir);
    let _ = std::fs::create_dir_all(&out_dir);
    let prefix = if args.out_prefix == "tier2" || args.out_prefix == "tier2_latest" {
        "tier2_multiturn_latest"
    } else {
        args.out_prefix.as_str()
    };
    let json_path = out_dir.join(format!("{prefix}.json"));
    let report = MultiTurnReport {
        suite: "tier2_multiturn_warm".to_string(),
        harness: args.harness.clone(),
        repo_id: "setu".to_string(),
        model: args
            .model
            .clone()
            .unwrap_or_else(|| "cli-default".to_string()),
        binary: binary_path.display().to_string(),
        timestamp_utc: utc_timestamp(),
        arm_a,
        arm_b,
    };
    match serde_json::to_string_pretty(&report) {
        Ok(mut text) => {
            text.push('\n');
            if let Err(e) = std::fs::write(&json_path, text) {
                eprintln!("error: failed to write {}: {e}", json_path.display());
                return 1;
            }
            println!("  Wrote: {}", json_path.display());
        }
        Err(e) => {
            eprintln!("error: serialize failed: {e}");
            return 1;
        }
    }
    0
}
