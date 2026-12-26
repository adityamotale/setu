//! Tier 3 live multi-file edit & refactor A/B benchmark (`git worktree` + test grading).
//!
//! Each arm (A baseline vs B + Setu MCP) runs inside its own detached `git worktree`
//! created from the target repository's `HEAD` and removed unconditionally on `Drop`.
//! Rust repositories share a pre-warmed `CARGO_TARGET_DIR` across both arms so neither
//! arm pays a cold dependency compile while source trees remain fully isolated.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
const EDIT_TOOL_NAMES: &[&str] = &[
    "edit_file",
    "write_file",
    "replace_file_content",
    "multi_replace_file_content",
    "write_to_file",
    "apply_patch",
    "str_replace",
    "patch",
    "edit",
    "write",
];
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

struct Tier3Args {
    harness: String,
    tasks_file: String,
    tasks: String,
    model: Option<String>,
    binary: String,
    out_dir: String,
    out_prefix: String,
    print_timeout: u64,
}

#[derive(Debug, Deserialize)]
struct EditTasksFile {
    #[serde(default = "default_suite_name")]
    suite: String,
    tasks: Vec<EditTaskSpec>,
}

fn default_suite_name() -> String {
    "exp2_edit_ab".to_string()
}

#[derive(Debug, Deserialize)]
struct EditTaskSpec {
    id: String,
    repo: String,
    #[serde(default = "default_category")]
    category: String,
    prompt: String,
    verify_cmd: Vec<String>,
    min_modified_files: usize,
    #[serde(default)]
    required_diff_substrings: Vec<String>,
}

fn default_category() -> String {
    "multi_file_edit".to_string()
}

#[derive(Debug, Clone, Serialize)]
struct TraceEntry {
    step: usize,
    tool: String,
    category: String,
    target: String,
}

#[derive(Debug, Clone, Serialize)]
struct EditArmResult {
    arm: String,
    task_id: String,
    repo_id: String,
    status: String,
    accuracy: String,
    verify_pass: bool,
    verify_s: f64,
    verify_exit_code: i32,
    verify_error_tail: String,
    modified_files: usize,
    modified_files_list: Vec<String>,
    min_modified_files: usize,
    diff_lines_added: usize,
    diff_lines_removed: usize,
    diff_checks_pass: bool,
    matched_diff_checks: Vec<String>,
    missing_diff_checks: Vec<String>,
    input_tokens: u64,
    output_tokens: u64,
    thinking_tokens: u64,
    cache_read_tokens: u64,
    total_tokens: u64,
    num_turns: u64,
    tool_calls_total: usize,
    schema_reads: usize,
    setu_calls: usize,
    grep_calls: usize,
    read_file_calls: usize,
    edit_calls: usize,
    build_test_calls: usize,
    other_calls: usize,
    unique_files_read: usize,
    unique_files_list: Vec<String>,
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
    build_prewarm_s: f64,
}

#[derive(Debug, Serialize)]
struct EditTaskResult {
    task_id: String,
    category: String,
    repo_id: String,
    arm_a: EditArmResult,
    arm_b: EditArmResult,
}

#[derive(Debug, Serialize)]
struct Tier3Report {
    suite: String,
    harness: String,
    model: String,
    binary: String,
    print_timeout_seconds: u64,
    timestamp_utc: String,
    calibrations: BTreeMap<String, RepoCalibration>,
    results: Vec<EditTaskResult>,
}

/// RAII guard for a detached `git worktree` removed unconditionally on drop.
struct WorktreeGuard {
    source_repo: PathBuf,
    worktree_path: PathBuf,
}

impl WorktreeGuard {
    fn create(source_repo: &Path, label: &str) -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let pid = std::process::id();
        let wt_path = std::env::temp_dir().join(format!("setu_exp2_wt_{label}_{pid}_{nanos}"));
        if wt_path.exists() {
            let _ = std::fs::remove_dir_all(&wt_path);
        }
        let status = Command::new("git")
            .args([
                "-C",
                &source_repo.display().to_string(),
                "worktree",
                "add",
                "--detach",
                &wt_path.display().to_string(),
                "HEAD",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("failed to spawn git worktree add: {e}"))?;
        if !status.status.success() {
            let stderr = String::from_utf8_lossy(&status.stderr);
            return Err(format!("git worktree add failed: {}", stderr.trim()));
        }
        Ok(Self {
            source_repo: source_repo.to_path_buf(),
            worktree_path: wt_path,
        })
    }

    fn path(&self) -> &Path {
        &self.worktree_path
    }
}

impl Drop for WorktreeGuard {
    fn drop(&mut self) {
        let _ = Command::new("git")
            .args([
                "-C",
                &self.source_repo.display().to_string(),
                "worktree",
                "remove",
                "--force",
                &self.worktree_path.display().to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if self.worktree_path.exists() {
            let _ = std::fs::remove_dir_all(&self.worktree_path);
        }
        let _ = Command::new("git")
            .args([
                "-C",
                &self.source_repo.display().to_string(),
                "worktree",
                "prune",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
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

/// RAII guard isolating MCP config and Arm B `AGENTS.md` routing snippet inside a worktree.
struct ArmEnvGuard {
    _mcp_guard: FileGuard,
    _agents_guard: Option<FileGuard>,
}

impl ArmEnvGuard {
    fn enter(
        harness: &str,
        worktree: &Path,
        enable_setu: bool,
        binary_path: &Path,
        cache_dir: &Path,
    ) -> Result<Self, String> {
        let mcp_guard = if harness == "agy" {
            let config_dir = worktree.join(".agents");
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
                                "--root", worktree.display().to_string(),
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
            let config_file = worktree.join("opencode.json");
            let guard = FileGuard::snapshot(config_file.clone(), None)?;
            let mut existing = guard
                .original
                .as_deref()
                .and_then(|b| serde_json::from_slice::<Value>(b).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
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
                        "--root", worktree.display().to_string(),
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
            }
            guard
        };

        let agents_guard = if enable_setu {
            let agents_path = worktree.join("AGENTS.md");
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

fn parse_args(args: &[String]) -> Result<Tier3Args, String> {
    let mut out = Tier3Args {
        harness: "agy".to_string(),
        tasks_file: "bench/exp2_edit_tasks.json".to_string(),
        tasks: "all".to_string(),
        model: None,
        binary: "./target/release/setu".to_string(),
        out_dir: "bench/results".to_string(),
        out_prefix: "exp2_edit".to_string(),
        print_timeout: 360,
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
            "-h" | "--help" => {
                return Err("usage: setu-bench tier3 [--harness agy|opencode] \
                     [--tasks-file bench/exp2_edit_tasks.json] [--tasks all|<csv>] \
                     [--model <slug>] [--binary <path>] [--out-dir <dir>] \
                     [--out-prefix exp2_edit] [--print-timeout 360]"
                    .to_string());
            }
            other => return Err(format!("unknown argument for tier3: {other}")),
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

fn val_to_inline(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn is_build_test_cmd(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("cargo test")
        || lower.contains("cargo check")
        || lower.contains("cargo build")
        || lower.contains("cargo clippy")
        || lower.contains("autoreconf")
        || lower.contains("./configure")
        || lower.contains("ctest")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| matches!(tok, "make" | "ninja" | "pytest" | "go"))
}

fn is_grep_shell_cmd(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    lower.contains("git grep")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| matches!(tok, "rg" | "grep" | "ag" | "ack" | "find"))
}

fn extract_file_target(args: &Map<String, Value>, wt_root: &Path) -> Option<String> {
    for key in FILE_ARG_KEYS {
        if let Some(raw) = args.get(*key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let p = Path::new(trimmed);
            if p.is_absolute()
                && let Ok(rel) = p.strip_prefix(wt_root)
            {
                return Some(rel.display().to_string());
            }
            return Some(trimmed.to_string());
        }
    }
    None
}

fn summarize_args(args: &Map<String, Value>, wt_root: &Path) -> String {
    if args.is_empty() {
        return String::new();
    }
    let fp = extract_file_target(args, wt_root);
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

fn classify_tool_call(
    tool_name: &str,
    args: &Map<String, Value>,
    wt_root: &Path,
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
                summarize_args(&inner_args, wt_root),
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
            summarize_args(&inner_args, wt_root),
            None,
        );
    }

    if SETU_TOOL_NAMES.contains(&lower.as_str()) {
        return (
            format!("setu:{raw}"),
            "setu".to_string(),
            summarize_args(args, wt_root),
            None,
        );
    }
    for st in SETU_TOOL_NAMES {
        if lower.ends_with(&format!("__{st}")) || lower == format!("setu.{st}") {
            return (
                format!("setu:{st}"),
                "setu".to_string(),
                summarize_args(args, wt_root),
                None,
            );
        }
    }
    if GREP_TOOL_NAMES.contains(&lower.as_str()) {
        return (
            raw.to_string(),
            "grep".to_string(),
            summarize_args(args, wt_root),
            None,
        );
    }
    if EDIT_TOOL_NAMES.contains(&lower.as_str()) {
        let fp = extract_file_target(args, wt_root);
        let target = fp
            .as_deref()
            .map(|p| compact_str(p, 90))
            .unwrap_or_else(|| summarize_args(args, wt_root));
        return (raw.to_string(), "edit".to_string(), target, None);
    }
    if FILE_READ_TOOL_NAMES.contains(&lower.as_str()) {
        let fp = extract_file_target(args, wt_root);
        if fp.as_deref().is_some_and(|p| p.contains("/mcp/setu/")) {
            let target = fp
                .as_deref()
                .map(|p| compact_str(p, 90))
                .unwrap_or_else(|| summarize_args(args, wt_root));
            return (raw.to_string(), "schema_read".to_string(), target, None);
        }
        let target = fp
            .as_deref()
            .map(|p| compact_str(p, 90))
            .unwrap_or_else(|| summarize_args(args, wt_root));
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
        let cat = if is_build_test_cmd(cmd) {
            "build_test"
        } else if is_grep_shell_cmd(cmd) {
            "grep"
        } else {
            "other"
        };
        return (raw.to_string(), cat.to_string(), compact_str(cmd, 90), None);
    }
    (
        raw.to_string(),
        "other".to_string(),
        summarize_args(args, wt_root),
        None,
    )
}

fn extract_tool_from_step(step: &Map<String, Value>) -> Option<(String, Map<String, Value>)> {
    for key in ["tool_info", "tool_call", "toolCall"] {
        if let Some(ti) = step.get(key).and_then(Value::as_object) {
            let name = ti
                .get("name")
                .or_else(|| ti.get("tool_name"))
                .or_else(|| ti.get("toolName"))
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
    res: &mut EditArmResult,
    unique_files: &mut Vec<String>,
    unique_set: &mut HashSet<String>,
    name: &str,
    args: &Map<String, Value>,
    wt_root: &Path,
) {
    let (display, cat, target, fp) = classify_tool_call(name, args, wt_root);
    let step = res.trace.len() + 1;
    res.trace.push(TraceEntry {
        step,
        tool: display,
        category: cat.clone(),
        target,
    });
    res.tool_calls_total += 1;
    match cat.as_str() {
        "schema_read" => res.schema_reads += 1,
        "setu" => {
            res.setu_calls += 1;
            res.setu_tool_seen_in_trace = true;
        }
        "grep" => res.grep_calls += 1,
        "file_read" => {
            res.read_file_calls += 1;
            if let Some(file) = fp
                && unique_set.insert(file.clone())
            {
                unique_files.push(file);
            }
        }
        "edit" => res.edit_calls += 1,
        "build_test" => res.build_test_calls += 1,
        _ => res.other_calls += 1,
    }
}

fn parse_agy_stream(stdout_text: &str, wt_root: &Path, res: &mut EditArmResult) -> String {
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
                            wt_root,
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

fn parse_opencode_stream(stdout_text: &str, wt_root: &Path, res: &mut EditArmResult) -> String {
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
                        wt_root,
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
    worktree: &Path,
    model: Option<&str>,
    print_timeout: u64,
    cargo_target_dir: Option<&Path>,
) -> Command {
    let mut cmd = if harness == "agy" {
        let mut c = Command::new("agy");
        c.args([
            "-p",
            prompt,
            "--output-format",
            "stream-json",
            "--dangerously-skip-permissions",
            "--no-server",
            "--print-timeout",
            &format!("{print_timeout}s"),
        ]);
        if let Some(m) = model {
            c.args(["--model", m]);
        }
        c
    } else {
        let mut c = Command::new("opencode");
        c.args(["run", "--format", "json", "--auto"]);
        if let Some(m) = model {
            c.args(["--model", m]);
        }
        c.arg(prompt);
        c
    };
    cmd.current_dir(worktree);
    if let Some(dir) = cargo_target_dir {
        cmd.env("CARGO_TARGET_DIR", dir);
    }
    cmd
}

fn prewarm_setu_cache(
    binary_path: &Path,
    worktree: &Path,
    cache_dir: &Path,
) -> Result<f64, String> {
    let t0 = Instant::now();
    let mut client = McpClient::spawn(binary_path, worktree, cache_dir, 30)?;
    client.initialize("setu-tier3-prewarm")?;
    let _ = client.call_tool("get_repo_map", &serde_json::json!({ "max_tokens": 256 }))?;
    client.close();
    Ok(round2(t0.elapsed().as_secs_f64()))
}

fn prewarm_rust_build(worktree: &Path, cargo_target_dir: &Path) -> Result<f64, String> {
    let t0 = Instant::now();
    let mut cmd = Command::new("cargo");
    cmd.args(["test", "--no-run"])
        .current_dir(worktree)
        .env("CARGO_TARGET_DIR", cargo_target_dir);
    let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(300))?;
    match outcome {
        Some((0, _, _)) => Ok(round2(t0.elapsed().as_secs_f64())),
        Some((code, _, stderr)) => Err(format!(
            "cargo test --no-run exited {code}: {}",
            compact_str(&stderr, 300)
        )),
        None => Err("cargo test --no-run timed out after 300s".to_string()),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_calibration_probe(
    harness: &str,
    enable_setu: bool,
    worktree: &Path,
    binary_path: &Path,
    cache_dir: &Path,
    model: Option<&str>,
    print_timeout: u64,
    cargo_target_dir: Option<&Path>,
) -> Result<f64, String> {
    let _guard = ArmEnvGuard::enter(harness, worktree, enable_setu, binary_path, cache_dir)?;
    let mut cmd = build_harness_cmd(
        harness,
        NOOP_PROMPT,
        worktree,
        model,
        print_timeout,
        cargo_target_dir,
    );
    let t0 = Instant::now();
    let _ = run_command_with_timeout(&mut cmd, Duration::from_secs(print_timeout + 30))?;
    Ok(round2(t0.elapsed().as_secs_f64()))
}

fn is_excluded_from_grading(rel_path: &str) -> bool {
    let norm = rel_path.trim().replace('\\', "/");
    norm == ".agents/mcp_config.json" || norm == "AGENTS.md" || norm == "opencode.json"
}

fn grade_worktree(
    worktree: &Path,
    task: &EditTaskSpec,
    cargo_target_dir: Option<&Path>,
    res: &mut EditArmResult,
) {
    let name_out = Command::new("git")
        .args(["-C", &worktree.display().to_string(), "diff", "--name-only"])
        .output();
    if let Ok(out) = name_out {
        let text = String::from_utf8_lossy(&out.stdout);
        let files: Vec<String> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !is_excluded_from_grading(l))
            .map(ToOwned::to_owned)
            .collect();
        res.modified_files = files.len();
        res.modified_files_list = files;
    }

    let diff_text = Command::new("git")
        .args(["-C", &worktree.display().to_string(), "diff"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff_text.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    res.diff_lines_added = added;
    res.diff_lines_removed = removed;

    let mut matched = Vec::new();
    let mut missing = Vec::new();
    for needle in &task.required_diff_substrings {
        if diff_text.contains(needle.as_str()) {
            matched.push(needle.clone());
        } else {
            missing.push(needle.clone());
        }
    }
    res.diff_checks_pass = missing.is_empty();
    res.matched_diff_checks = matched;
    res.missing_diff_checks = missing;

    if let Some((prog, cmd_args)) = task.verify_cmd.split_first() {
        let mut cmd = Command::new(prog);
        cmd.args(cmd_args).current_dir(worktree);
        if let Some(dir) = cargo_target_dir {
            cmd.env("CARGO_TARGET_DIR", dir);
        }
        let t0 = Instant::now();
        let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(240));
        res.verify_s = round2(t0.elapsed().as_secs_f64());
        match outcome {
            Ok(Some((code, stdout, stderr))) => {
                res.verify_exit_code = code;
                res.verify_pass = code == 0;
                if code != 0 {
                    let combined = if stderr.trim().is_empty() {
                        stdout
                    } else {
                        stderr
                    };
                    let start = combined.len().saturating_sub(400);
                    res.verify_error_tail = compact_str(&combined[start..], 300);
                }
            }
            Ok(None) => {
                res.verify_exit_code = -1;
                res.verify_pass = false;
                res.verify_error_tail = "verify_cmd timed out after 240s".to_string();
            }
            Err(e) => {
                res.verify_exit_code = -1;
                res.verify_pass = false;
                res.verify_error_tail = compact_str(&e, 300);
            }
        }
    }

    let ok =
        res.verify_pass && res.modified_files >= task.min_modified_files && res.diff_checks_pass;
    res.accuracy = if ok { "PASS" } else { "FAIL" }.to_string();
}

#[allow(clippy::too_many_arguments)]
fn run_edit_arm(
    harness: &str,
    arm: &str,
    enable_setu: bool,
    task: &EditTaskSpec,
    source_repo: &Path,
    binary_path: &Path,
    model: Option<&str>,
    print_timeout: u64,
    init_baseline_s: f64,
    cargo_target_dir: Option<&Path>,
) -> EditArmResult {
    let mut res = EditArmResult {
        arm: arm.to_string(),
        task_id: task.id.clone(),
        repo_id: task.repo.clone(),
        status: "ERROR".to_string(),
        accuracy: "FAIL".to_string(),
        verify_pass: false,
        verify_s: 0.0,
        verify_exit_code: -1,
        verify_error_tail: String::new(),
        modified_files: 0,
        modified_files_list: Vec::new(),
        min_modified_files: task.min_modified_files,
        diff_lines_added: 0,
        diff_lines_removed: 0,
        diff_checks_pass: false,
        matched_diff_checks: Vec::new(),
        missing_diff_checks: Vec::new(),
        input_tokens: 0,
        output_tokens: 0,
        thinking_tokens: 0,
        cache_read_tokens: 0,
        total_tokens: 0,
        num_turns: 0,
        tool_calls_total: 0,
        schema_reads: 0,
        setu_calls: 0,
        grep_calls: 0,
        read_file_calls: 0,
        edit_calls: 0,
        build_test_calls: 0,
        other_calls: 0,
        unique_files_read: 0,
        unique_files_list: Vec::new(),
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

    let wt_label = format!("{}_{arm}", task.id);
    let wt_guard = match WorktreeGuard::create(source_repo, &wt_label) {
        Ok(g) => g,
        Err(e) => {
            res.error = e;
            return res;
        }
    };
    let wt_path = wt_guard.path();

    let cache_dir = match TempDir::new(&format!("setu_exp2_cache_{wt_label}")) {
        Ok(c) => c,
        Err(e) => {
            res.error = format!("failed to create temp cache: {e}");
            return res;
        }
    };

    if enable_setu && let Err(e) = prewarm_setu_cache(binary_path, wt_path, cache_dir.path()) {
        res.error = format!("setu prewarm failed: {e}");
        return res;
    }

    let env_guard =
        match ArmEnvGuard::enter(harness, wt_path, enable_setu, binary_path, cache_dir.path()) {
            Ok(g) => g,
            Err(e) => {
                res.error = e;
                return res;
            }
        };

    let mut cmd = build_harness_cmd(
        harness,
        &task.prompt,
        wt_path,
        model,
        print_timeout,
        cargo_target_dir,
    );
    let t0 = Instant::now();
    let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(print_timeout + 30));
    let raw_s = t0.elapsed().as_secs_f64();
    res.raw_duration_s = round2(raw_s);
    res.net_task_s = round2((raw_s - init_baseline_s).max(0.0));

    // Remove temporary MCP config and AGENTS.md snippet before grading git diff.
    drop(env_guard);

    match outcome {
        Ok(Some((code, stdout, stderr))) => {
            let response_text = if harness == "agy" {
                parse_agy_stream(&stdout, wt_path, &mut res)
            } else {
                parse_opencode_stream(&stdout, wt_path, &mut res)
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
            res.response_preview = compact_str(&response_text, 400);
        }
        Ok(None) => {
            res.status = "TIMEOUT".to_string();
            res.error = format!("exceeded {}s wall-clock timeout", print_timeout + 30);
        }
        Err(e) => {
            res.error = e;
        }
    }

    grade_worktree(wt_path, task, cargo_target_dir, &mut res);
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
                format!("{}. `{}` [{}]", t.step, t.tool, t.category)
            } else {
                format!("{}. `{}` [{}] ({})", t.step, t.tool, t.category, t.target)
            }
        })
        .collect();
    if trace.len() > max_rows {
        lines.push(format!("... (+{} more)", trace.len() - max_rows));
    }
    lines
}

fn render_markdown(report: &Tier3Report) -> String {
    let mut lines = vec![
        "# Tier 3 Real Multi-File Edit & Refactor A/B Benchmark Report".to_string(),
        String::new(),
        format!("- Harness: `{}`", report.harness),
        format!("- Model: `{}`", report.model),
        format!("- Binary: `{}`", report.binary),
        format!("- Per-arm timeout: `{}s`", report.print_timeout_seconds),
        format!("- Timestamp (UTC): `{}`", report.timestamp_utc),
        String::new(),
        "## Init-Time & Build Calibration Baselines".to_string(),
        String::new(),
        "| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` | `build_prewarm_s` |"
            .to_string(),
        "| --- | ---: | ---: | ---: | ---: |".to_string(),
    ];
    for (repo_id, cal) in &report.calibrations {
        lines.push(format!(
            "| `{repo_id}` | {:.2} | {:.2} | {:.2} | {:.2} |",
            cal.arm_a_init_s, cal.arm_b_prewarm_s, cal.arm_b_init_s, cal.build_prewarm_s
        ));
    }

    lines.extend([
        String::new(),
        "## Summary (Arm A Baseline vs Arm B + Setu)".to_string(),
        String::new(),
        "| Task | Arm | PASS | Verify | Files | Tokens | Delta % | Net s | Calls | Schema | \
         Input | Output | Thinking | Cache Read |"
            .to_string(),
        "| --- | --- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | \
         ---: | ---: |"
            .to_string(),
    ]);

    let (mut tot_a_tok, mut tot_b_tok) = (0u64, 0u64);
    let (mut tot_a_net, mut tot_b_net) = (0.0f64, 0.0f64);
    let (mut tot_a_calls, mut tot_b_calls) = (0usize, 0usize);
    let (mut tot_a_schema, mut tot_b_schema) = (0usize, 0usize);
    let (mut pass_a, mut pass_b) = (0usize, 0usize);

    for tr in &report.results {
        let (a, b) = (&tr.arm_a, &tr.arm_b);
        let delta = fmt_delta(a.total_tokens, b.total_tokens);
        lines.push(format!(
            "| `{}` | A (Base) | {} | {} | {}/{} | {} | - | {:.2} | {} | {} | {} | {} | {} | {} |",
            tr.task_id,
            a.accuracy,
            if a.verify_pass { "OK" } else { "FAIL" },
            a.modified_files,
            a.min_modified_files,
            a.total_tokens,
            a.net_task_s,
            a.tool_calls_total,
            a.schema_reads,
            a.input_tokens,
            a.output_tokens,
            a.thinking_tokens,
            a.cache_read_tokens
        ));
        lines.push(format!(
            "| `{}` | B (+Setu) | {} | {} | {}/{} | {} | {} | {:.2} | {} | {} | {} | {} | {} | {} |",
            tr.task_id,
            b.accuracy,
            if b.verify_pass { "OK" } else { "FAIL" },
            b.modified_files,
            b.min_modified_files,
            b.total_tokens,
            delta,
            b.net_task_s,
            b.tool_calls_total,
            b.schema_reads,
            b.input_tokens,
            b.output_tokens,
            b.thinking_tokens,
            b.cache_read_tokens
        ));
        tot_a_tok += a.total_tokens;
        tot_b_tok += b.total_tokens;
        tot_a_net += a.net_task_s;
        tot_b_net += b.net_task_s;
        tot_a_calls += a.tool_calls_total;
        tot_b_calls += b.tool_calls_total;
        tot_a_schema += a.schema_reads;
        tot_b_schema += b.schema_reads;
        if a.accuracy == "PASS" {
            pass_a += 1;
        }
        if b.accuracy == "PASS" {
            pass_b += 1;
        }
    }
    let n = report.results.len();
    lines.push(format!(
        "| **TOTAL** | A (Base) | {pass_a}/{n} | - | - | **{tot_a_tok}** | - | {tot_a_net:.2} | \
         {tot_a_calls} | {tot_a_schema} | - | - | - | - |"
    ));
    lines.push(format!(
        "| **TOTAL** | B (+Setu) | {pass_b}/{n} | - | - | **{tot_b_tok}** | **{}** | \
         {tot_b_net:.2} | {tot_b_calls} | {tot_b_schema} | - | - | - | - |",
        fmt_delta(tot_a_tok, tot_b_tok)
    ));

    lines.extend([
        String::new(),
        "## Edit-Session Tool Phase Breakdown".to_string(),
        String::new(),
        "| Task | Arm | Setu | Grep | ReadFile (Uniq) | Edit | Build/Test | Schema | Other | \
         Total |"
            .to_string(),
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |".to_string(),
    ]);
    for tr in &report.results {
        for (label, arm) in [("A (Base)", &tr.arm_a), ("B (+Setu)", &tr.arm_b)] {
            lines.push(format!(
                "| `{}` | {label} | {} | {} | {} ({}) | {} | {} | {} | {} | {} |",
                tr.task_id,
                arm.setu_calls,
                arm.grep_calls,
                arm.read_file_calls,
                arm.unique_files_read,
                arm.edit_calls,
                arm.build_test_calls,
                arm.schema_reads,
                arm.other_calls,
                arm.tool_calls_total
            ));
        }
    }

    lines.extend([
        String::new(),
        "## Side-by-Side Tool Traces".to_string(),
        String::new(),
    ]);
    for tr in &report.results {
        lines.push(format!("### `{}` (`{}`)", tr.task_id, tr.repo_id));
        lines.push(String::new());
        lines.push("| Step | Arm A (Baseline) | Arm B (+ Setu) |".to_string());
        lines.push("| ---: | --- | --- |".to_string());
        let col_a = render_trace_column(&tr.arm_a.trace, 40);
        let col_b = render_trace_column(&tr.arm_b.trace, 40);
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

    lines.join("\n") + "\n"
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

    let tasks_path = resolve_path(&root, &args.tasks_file);
    let tasks_text = match std::fs::read_to_string(&tasks_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: failed to read {}: {e}", tasks_path.display());
            return 1;
        }
    };
    let tasks_file: EditTasksFile = match serde_json::from_str(&tasks_text) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: failed to parse {}: {e}", tasks_path.display());
            return 1;
        }
    };

    let selected: Vec<&EditTaskSpec> = if args.tasks.trim().eq_ignore_ascii_case("all") {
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

    // Per-repo shared warm CARGO_TARGET_DIR for Rust repos (auto-removed on drop).
    let mut target_dirs: HashMap<String, TempDir> = HashMap::new();
    let mut calibrations: BTreeMap<String, RepoCalibration> = BTreeMap::new();

    for task in &selected {
        if calibrations.contains_key(&task.repo) {
            continue;
        }
        let Some(source_repo) = repo_map.get(&task.repo) else {
            eprintln!("error: repo '{}' not in bench/repos.json", task.repo);
            return 1;
        };
        if !source_repo.is_dir() {
            eprintln!(
                "error: repo '{}' missing at {}",
                task.repo,
                source_repo.display()
            );
            return 1;
        }

        let is_rust = source_repo.join("Cargo.toml").is_file();
        let target_dir = if is_rust {
            match TempDir::new(&format!("setu_exp2_target_{}", task.repo)) {
                Ok(t) => Some(t),
                Err(e) => {
                    eprintln!("error: failed to create target temp dir: {e}");
                    return 1;
                }
            }
        } else {
            None
        };
        let target_path = target_dir.as_ref().map(TempDir::path);

        let cal_wt = match WorktreeGuard::create(source_repo, &format!("cal_{}", task.repo)) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("error: calibration worktree failed for {}: {e}", task.repo);
                return 1;
            }
        };
        let cal_cache = match TempDir::new(&format!("setu_exp2_calcache_{}", task.repo)) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("error: failed to create cal cache: {e}");
                return 1;
            }
        };

        let build_prewarm_s = if let Some(tp) = target_path {
            eprintln!("[cal:{}] Pre-warming shared CARGO_TARGET_DIR...", task.repo);
            match prewarm_rust_build(cal_wt.path(), tp) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: rust pre-warm failed for {}: {e}", task.repo);
                    return 1;
                }
            }
        } else {
            0.0
        };

        eprintln!("[cal:{}] Measuring Arm A init baseline...", task.repo);
        let arm_a_init_s = match run_calibration_probe(
            &args.harness,
            false,
            cal_wt.path(),
            &binary_path,
            cal_cache.path(),
            args.model.as_deref(),
            args.print_timeout,
            target_path,
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: Arm A calibration failed for {}: {e}", task.repo);
                return 1;
            }
        };

        eprintln!("[cal:{}] Pre-warming Setu cache for Arm B...", task.repo);
        let arm_b_prewarm_s =
            match prewarm_setu_cache(&binary_path, cal_wt.path(), cal_cache.path()) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: Setu pre-warm failed for {}: {e}", task.repo);
                    return 1;
                }
            };

        eprintln!("[cal:{}] Measuring Arm B warm init baseline...", task.repo);
        let arm_b_init_s = match run_calibration_probe(
            &args.harness,
            true,
            cal_wt.path(),
            &binary_path,
            cal_cache.path(),
            args.model.as_deref(),
            args.print_timeout,
            target_path,
        ) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: Arm B calibration failed for {}: {e}", task.repo);
                return 1;
            }
        };
        eprintln!(
            "  -> {} init baselines: arm_a_init_s={arm_a_init_s:.2}s \
             arm_b_prewarm_s={arm_b_prewarm_s:.2}s arm_b_init_s={arm_b_init_s:.2}s \
             build_prewarm_s={build_prewarm_s:.2}s",
            task.repo
        );

        calibrations.insert(
            task.repo.clone(),
            RepoCalibration {
                arm_a_init_s,
                arm_b_init_s,
                arm_b_prewarm_s,
                build_prewarm_s,
            },
        );
        if let Some(td) = target_dir {
            target_dirs.insert(task.repo.clone(), td);
        }
    }

    let mut results = Vec::with_capacity(selected.len());
    for task in selected {
        let Some(source_repo) = repo_map.get(&task.repo) else {
            return 1;
        };
        let Some(cal) = calibrations.get(&task.repo) else {
            return 1;
        };
        let target_path = target_dirs.get(&task.repo).map(TempDir::path);

        eprintln!(
            "\n[{}] Running Arm A (Baseline) on {}...",
            task.id, task.repo
        );
        let arm_a = run_edit_arm(
            &args.harness,
            "A",
            false,
            task,
            source_repo,
            &binary_path,
            args.model.as_deref(),
            args.print_timeout,
            cal.arm_a_init_s,
            target_path,
        );
        eprintln!(
            "  -> Arm A: status={} acc={} verify={} files={}/{} tok={} calls={} \
             (setu={} grep={} read={} edit={} build={} schema={}) net={:.2}s",
            arm_a.status,
            arm_a.accuracy,
            arm_a.verify_pass,
            arm_a.modified_files,
            arm_a.min_modified_files,
            arm_a.total_tokens,
            arm_a.tool_calls_total,
            arm_a.setu_calls,
            arm_a.grep_calls,
            arm_a.read_file_calls,
            arm_a.edit_calls,
            arm_a.build_test_calls,
            arm_a.schema_reads,
            arm_a.net_task_s
        );

        eprintln!("[{}] Running Arm B (+ Setu) on {}...", task.id, task.repo);
        let arm_b = run_edit_arm(
            &args.harness,
            "B",
            true,
            task,
            source_repo,
            &binary_path,
            args.model.as_deref(),
            args.print_timeout,
            cal.arm_b_init_s,
            target_path,
        );
        eprintln!(
            "  -> Arm B: status={} acc={} verify={} files={}/{} tok={} calls={} \
             (setu={} grep={} read={} edit={} build={} schema={}) net={:.2}s",
            arm_b.status,
            arm_b.accuracy,
            arm_b.verify_pass,
            arm_b.modified_files,
            arm_b.min_modified_files,
            arm_b.total_tokens,
            arm_b.tool_calls_total,
            arm_b.setu_calls,
            arm_b.grep_calls,
            arm_b.read_file_calls,
            arm_b.edit_calls,
            arm_b.build_test_calls,
            arm_b.schema_reads,
            arm_b.net_task_s
        );

        results.push(EditTaskResult {
            task_id: task.id.clone(),
            category: task.category.clone(),
            repo_id: task.repo.clone(),
            arm_a,
            arm_b,
        });
    }

    let report = Tier3Report {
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

    eprintln!("\n=== Tier 3 Edit A/B Summary ===");
    for tr in &report.results {
        let (a, b) = (&tr.arm_a, &tr.arm_b);
        eprintln!(
            "  {}: A[{} {} tok, {} files, {} calls, net={:.2}s] vs \
             B[{} {} tok ({}), {} files, {} calls ({} setu), net={:.2}s]",
            tr.task_id,
            a.accuracy,
            a.total_tokens,
            a.modified_files,
            a.tool_calls_total,
            a.net_task_s,
            b.accuracy,
            b.total_tokens,
            fmt_delta(a.total_tokens, b.total_tokens),
            b.modified_files,
            b.tool_calls_total,
            b.setu_calls,
            b.net_task_s,
        );
    }
    eprintln!(
        "\nWrote:\n  - {}\n  - {}",
        json_path.display(),
        md_path.display()
    );
    0
}
