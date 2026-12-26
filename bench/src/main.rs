//! Standalone CLI harness for Setu benchmarks (`setup`, `tier1`, `tier2`, `tier3`).
//!
//! Kept outside the root workspace so `cargo install setu` never builds or
//! installs benchmark tooling. Zero third-party CLI frameworks are used.

mod setup;
mod tier1;
mod tier2;
mod tier3;

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

/// Return the repository root directory (parent of `bench/`).
pub(crate) fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir)
}

/// Resolve a CLI path relative to `root` when it is not already absolute.
pub(crate) fn resolve_path(root: &Path, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

/// Return current UTC timestamp formatted as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub(crate) fn utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Create a unique temporary directory under `std::env::temp_dir()`.
pub(crate) fn make_temp_dir(prefix: &str) -> std::io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for attempt in 0u32..32 {
        let candidate = std::env::temp_dir().join(format!("{prefix}_{pid}_{nanos}_{attempt}"));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create temp dir",
    ))
}

/// RAII guard that removes a temporary directory on drop.
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(crate) fn new(prefix: &str) -> std::io::Result<Self> {
        Ok(Self {
            path: make_temp_dir(prefix)?,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Minimal stdio JSON-RPC client for driving `setu serve`.
pub(crate) struct McpClient {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: std::io::BufReader<std::process::ChildStdout>,
    next_id: u64,
}

impl McpClient {
    /// Spawn `<binary> serve --root <repo_root> --cache-dir <cache_dir> --idle-secs <secs>`.
    pub(crate) fn spawn(
        binary: &Path,
        repo_root: &Path,
        cache_dir: &Path,
        idle_secs: u64,
    ) -> Result<Self, String> {
        let mut child = std::process::Command::new(binary)
            .args([
                "serve",
                "--root",
                &repo_root.display().to_string(),
                "--cache-dir",
                &cache_dir.display().to_string(),
                "--idle-secs",
                &idle_secs.to_string(),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", binary.display()))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "missing child stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "missing child stdout".to_string())?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: std::io::BufReader::new(stdout),
            next_id: 1,
        })
    }

    fn send_json(&mut self, payload: &serde_json::Value) -> Result<(), String> {
        use std::io::Write;
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MCP stdin closed".to_string())?;
        let line = serde_json::to_string(payload).map_err(|e| e.to_string())?;
        writeln!(stdin, "{line}").map_err(|e| format!("MCP stdin write failed: {e}"))?;
        stdin
            .flush()
            .map_err(|e| format!("MCP stdin flush failed: {e}"))
    }

    fn recv_for_id(&mut self, target_id: u64) -> Result<serde_json::Value, String> {
        use std::io::BufRead;
        let mut buf = String::new();
        loop {
            buf.clear();
            let n = self
                .stdout
                .read_line(&mut buf)
                .map_err(|e| format!("MCP stdout read failed: {e}"))?;
            if n == 0 {
                let mut stderr_tail = String::new();
                if let Some(mut err) = self.child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut err, &mut stderr_tail);
                    let start = stderr_tail.len().saturating_sub(800);
                    stderr_tail = stderr_tail[start..].to_string();
                }
                return Err(format!(
                    "MCP server closed stdout unexpectedly; stderr: {stderr_tail}"
                ));
            }
            let trimmed = buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let msg: serde_json::Value =
                serde_json::from_str(trimmed).map_err(|e| format!("invalid MCP JSON: {e}"))?;
            if msg.get("id").and_then(serde_json::Value::as_u64) == Some(target_id) {
                if let Some(err) = msg.get("error") {
                    return Err(format!("MCP JSON-RPC error: {err}"));
                }
                return Ok(msg);
            }
        }
    }

    pub(crate) fn request(
        &mut self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let req_id = self.next_id;
        self.next_id += 1;
        let mut payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        self.send_json(&payload)?;
        self.recv_for_id(req_id)
    }

    pub(crate) fn notify(
        &mut self,
        method: &str,
        params: Option<serde_json::Value>,
    ) -> Result<(), String> {
        let mut payload = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        self.send_json(&payload)
    }

    pub(crate) fn initialize(&mut self, client_name: &str) -> Result<(), String> {
        self.request(
            "initialize",
            Some(serde_json::json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": client_name, "version": "1.0" }
            })),
        )?;
        self.notify("notifications/initialized", None)
    }

    pub(crate) fn call_tool(
        &mut self,
        name: &str,
        args: &serde_json::Value,
    ) -> Result<(String, f64), String> {
        let t0 = std::time::Instant::now();
        let resp = self.request(
            "tools/call",
            Some(serde_json::json!({ "name": name, "arguments": args })),
        )?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let result = resp
            .get("result")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let content = result.get("content").and_then(serde_json::Value::as_array);
        let mut parts = Vec::new();
        if let Some(items) = content {
            for item in items {
                if item.get("type").and_then(serde_json::Value::as_str) == Some("text")
                    && let Some(text) = item.get("text").and_then(serde_json::Value::as_str)
                {
                    parts.push(text.to_string());
                }
            }
        }
        if result.get("isError").and_then(serde_json::Value::as_bool) == Some(true) {
            let msg = parts.first().map(String::as_str).unwrap_or("unknown error");
            return Err(format!("tool {name} returned error: {msg}"));
        }
        Ok((parts.join("\n"), elapsed_ms))
    }

    pub(crate) fn close(mut self) {
        self.stdin.take();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.stdin.take();
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Shared repository manifest entry from `bench/repos.json`.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct RepoEntry {
    pub(crate) id: String,
    pub(crate) ecosystem: String,
    pub(crate) url: Option<String>,
    pub(crate) path: String,
    pub(crate) commit: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
}

/// Top-level `bench/repos.json` manifest.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct ReposManifest {
    pub(crate) repos: Vec<RepoEntry>,
}

pub(crate) fn load_manifest(root: &Path) -> Result<ReposManifest, String> {
    let path = root.join("bench/repos.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("failed to parse {}: {e}", path.display()))
}

fn print_usage() {
    eprintln!("usage: setu-bench <setup|tier1|tier2|tier3> [options]");
    eprintln!("  setup  [--repos all|<csv>] [--pin]");
    eprintln!(
        "  tier1  [--repos all|<csv>] [--binary ./target/release/setu] \
         [--rg-bin rg] [--out-dir bench/results] [--skip-rg]"
    );
    eprintln!(
        "  tier2  [--harness agy|opencode] [--tasks-file bench/tier2_tasks.json] \
         [--tasks all|<csv>] [--model <slug>] [--binary ./target/release/setu] \
         [--out-dir bench/results] [--out-prefix tier2] [--print-timeout 240]"
    );
    eprintln!(
        "  tier3  [--harness agy|opencode] [--tasks-file bench/exp2_edit_tasks.json] \
         [--tasks all|<csv>] [--model <slug>] [--binary ./target/release/setu] \
         [--out-dir bench/results] [--out-prefix exp2_edit] [--print-timeout 360]"
    );
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        print_usage();
        return ExitCode::from(2);
    };
    let rest: Vec<String> = args.collect();
    let code = match cmd.as_str() {
        "setup" => setup::run(&rest),
        "tier1" => tier1::run(&rest),
        "tier2" => tier2::run(&rest),
        "tier3" => tier3::run(&rest),
        "-h" | "--help" | "help" => {
            print_usage();
            0
        }
        other => {
            eprintln!("error: unknown subcommand '{other}'");
            print_usage();
            2
        }
    };
    ExitCode::from(code)
}
