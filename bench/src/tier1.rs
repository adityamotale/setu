//! Tier 1 benchmark runner comparing Setu MCP tools against ripgrep (`rg`).
//!
//! Writes `tier1_latest.json` and `tier1_latest.md` into `--out-dir` with exact
//! schema parity to the original Python runner.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{McpClient, RepoEntry, TempDir, load_manifest, repo_root, resolve_path, utc_timestamp};

const RG_CAP_LINES: usize = 50;
const RG_CAP_BYTES: usize = 16 * 1024;
const MRR_TOP_K: usize = 20;
const CATEGORIES: [&str; 5] = [
    "exact_symbol",
    "prefix_symbol",
    "nl_concept",
    "trigram_substring",
    "anchored",
];

struct Tier1Args {
    repos: String,
    binary: String,
    out_dir: String,
    skip_rg: bool,
    rg_bin: String,
}

#[derive(Debug, Deserialize)]
struct Suite {
    queries: Vec<SuiteQuery>,
}

#[derive(Debug, Deserialize)]
struct SuiteQuery {
    id: String,
    category: String,
    tool: String,
    args: Value,
    rg_pattern: String,
    #[serde(default)]
    rg_fixed: bool,
    expected_files: Vec<String>,
    #[serde(default)]
    expected_line_range: Option<Vec<u32>>,
}

#[derive(Debug, Serialize)]
struct QueryRow {
    id: String,
    category: String,
    tool: String,
    query: String,
    rg_pattern: String,
    rg_fixed: bool,
    setu_ms: f64,
    setu_bytes: usize,
    setu_rank: Option<usize>,
    rg_ms: Option<f64>,
    rg_raw_bytes: Option<usize>,
    rg_capped_bytes: Option<usize>,
    rg_rank: Option<usize>,
}

#[derive(Debug, Serialize)]
struct SummaryMetrics {
    count: usize,
    skip_rg: bool,
    setu_recall_at_5: f64,
    rg_recall_at_5: Option<f64>,
    setu_mrr: f64,
    rg_mrr: Option<f64>,
    setu_p50_ms: f64,
    setu_p95_ms: f64,
    rg_p50_ms: Option<f64>,
    rg_p95_ms: Option<f64>,
    setu_avg_bytes: f64,
    rg_avg_raw_bytes: Option<f64>,
    rg_avg_capped_bytes: Option<f64>,
    byte_reduction_vs_raw_pct: Option<f64>,
    byte_reduction_vs_capped_pct: Option<f64>,
}

#[derive(Debug, Serialize)]
struct RepoReport {
    id: String,
    ecosystem: String,
    commit: String,
    files: usize,
    cold_index_ms: f64,
    warm_repo_map_ms: f64,
    warm_repo_map_bytes: usize,
    index_mib: f64,
    metrics: SummaryMetrics,
    queries: Vec<QueryRow>,
}

#[derive(Debug, Serialize)]
struct Tier1Report {
    binary: String,
    timestamp_utc: String,
    skip_rg: bool,
    repos: Vec<RepoReport>,
    overall: SummaryMetrics,
    by_category: std::collections::BTreeMap<String, SummaryMetrics>,
}

fn parse_args(args: &[String]) -> Result<Tier1Args, String> {
    let mut out = Tier1Args {
        repos: "all".to_string(),
        binary: "./target/release/setu".to_string(),
        out_dir: "bench/results".to_string(),
        skip_rg: false,
        rg_bin: "rg".to_string(),
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repos" => {
                i += 1;
                out.repos = args.get(i).cloned().ok_or("missing value for --repos")?;
            }
            "--binary" => {
                i += 1;
                out.binary = args.get(i).cloned().ok_or("missing value for --binary")?;
            }
            "--out-dir" => {
                i += 1;
                out.out_dir = args.get(i).cloned().ok_or("missing value for --out-dir")?;
            }
            "--rg-bin" => {
                i += 1;
                out.rg_bin = args.get(i).cloned().ok_or("missing value for --rg-bin")?;
            }
            "--skip-rg" => out.skip_rg = true,
            "-h" | "--help" => {
                return Err(
                    "usage: setu-bench tier1 [--repos all|<csv>] [--binary <path>] \
                     [--rg-bin <path>] [--out-dir <dir>] [--skip-rg]"
                        .to_string(),
                );
            }
            other => return Err(format!("unknown argument for tier1: {other}")),
        }
        i += 1;
    }
    Ok(out)
}

fn round_to(val: f64, decimals: u32) -> f64 {
    let factor = 10_f64.powi(decimals as i32);
    (val * factor).round() / factor
}

fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = (sorted.len() - 1) as f64 * (p / 100.0);
    let lo = idx as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    let frac = idx - lo as f64;
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

fn count_repo_files(repo_path: &Path, has_rg: bool, rg_bin: &str) -> usize {
    if has_rg
        && let Ok(out) = Command::new(rg_bin)
            .arg("--files")
            .current_dir(repo_path)
            .output()
        && out.status.success()
    {
        return String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
    }
    if let Ok(out) = Command::new("git")
        .arg("ls-files")
        .current_dir(repo_path)
        .output()
        && out.status.success()
    {
        return String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
    }
    let mut count = 0usize;
    let mut stack = vec![repo_path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                count += 1;
            }
        }
    }
    count
}

fn norm_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    replaced.strip_prefix("./").unwrap_or(&replaced).to_string()
}

fn matches_expected(
    file_path: &str,
    line_1based: u32,
    expected_files: &[String],
    expected_line_range: Option<&[u32]>,
) -> bool {
    let norm = norm_rel_path(file_path);
    if !expected_files.iter().any(|ef| ef == &norm) {
        return false;
    }
    if let Some(range) = expected_line_range
        && range.len() == 2
    {
        return range[0] <= line_1based && line_1based <= range[1];
    }
    true
}

/// Parse `path:line` from `[sym:42] src/foo.rs:12-34 ...` or `[tag] src/foo.rs:12 ...`.
fn parse_setu_line(line: &str, is_symbol_tool: bool) -> Option<(&str, u32)> {
    let rest = line.strip_prefix('[')?;
    let bracket_end = rest.find(']')?;
    let tag = &rest[..bracket_end];
    if is_symbol_tool {
        let id = tag.strip_prefix("sym:")?;
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let after = rest[bracket_end + 1..].trim_start();
    let token = after.split_whitespace().next()?;
    let (file_part, line_part) = token.split_once(':')?;
    let num_str = line_part.split('-').next()?;
    let line_no = num_str.parse::<u32>().ok()?;
    Some((file_part, line_no))
}

fn parse_rg_line(line: &str) -> Option<(&str, u32)> {
    let mut parts = line.splitn(3, ':');
    let file_part = parts.next()?;
    let line_str = parts.next()?;
    if parts.next().is_none() || file_part.is_empty() {
        return None;
    }
    let line_no = line_str.parse::<u32>().ok()?;
    Some((file_part, line_no))
}

fn find_setu_rank(
    text: &str,
    tool: &str,
    expected_files: &[String],
    expected_line_range: Option<&[u32]>,
) -> Option<usize> {
    let is_sym = tool == "search_symbols";
    let mut rank = 0usize;
    for line in text.lines() {
        let Some((fp, ln)) = parse_setu_line(line, is_sym) else {
            continue;
        };
        rank += 1;
        if rank > MRR_TOP_K {
            return None;
        }
        if matches_expected(fp, ln, expected_files, expected_line_range) {
            return Some(rank);
        }
    }
    None
}

fn find_rg_rank(
    stdout: &str,
    expected_files: &[String],
    expected_line_range: Option<&[u32]>,
) -> Option<usize> {
    let mut rank = 0usize;
    for line in stdout.lines() {
        let Some((fp, ln)) = parse_rg_line(line) else {
            continue;
        };
        rank += 1;
        if rank > MRR_TOP_K {
            return None;
        }
        if matches_expected(fp, ln, expected_files, expected_line_range) {
            return Some(rank);
        }
    }
    None
}

fn cap_rg_output(stdout_bytes: &[u8]) -> usize {
    let mut bytes = 0usize;
    let mut lines = 0usize;
    for b in stdout_bytes {
        bytes += 1;
        if *b == b'\n' {
            lines += 1;
            if lines >= RG_CAP_LINES {
                break;
            }
        }
    }
    bytes.min(RG_CAP_BYTES)
}

fn run_rg(
    repo_path: &Path,
    pattern: &str,
    fixed: bool,
    rg_bin: &str,
) -> (String, usize, usize, f64) {
    let mut cmd = Command::new(rg_bin);
    cmd.args(["--line-number", "--no-heading", "--smart-case"])
        .current_dir(repo_path);
    if fixed {
        cmd.arg("-F");
    }
    cmd.arg(pattern);
    let t0 = Instant::now();
    let out = cmd.output();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let stdout_bytes = out.map(|o| o.stdout).unwrap_or_default();
    let raw_bytes = stdout_bytes.len();
    let capped_bytes = cap_rg_output(&stdout_bytes);
    let text = String::from_utf8_lossy(&stdout_bytes).into_owned();
    (text, raw_bytes, capped_bytes, elapsed_ms)
}

fn summarize_queries(rows: &[&QueryRow], skip_rg: bool) -> SummaryMetrics {
    let n = rows.len();
    if n == 0 {
        return SummaryMetrics {
            count: 0,
            skip_rg,
            setu_recall_at_5: 0.0,
            rg_recall_at_5: (!skip_rg).then_some(0.0),
            setu_mrr: 0.0,
            rg_mrr: (!skip_rg).then_some(0.0),
            setu_p50_ms: 0.0,
            setu_p95_ms: 0.0,
            rg_p50_ms: (!skip_rg).then_some(0.0),
            rg_p95_ms: (!skip_rg).then_some(0.0),
            setu_avg_bytes: 0.0,
            rg_avg_raw_bytes: (!skip_rg).then_some(0.0),
            rg_avg_capped_bytes: (!skip_rg).then_some(0.0),
            byte_reduction_vs_raw_pct: (!skip_rg).then_some(0.0),
            byte_reduction_vs_capped_pct: (!skip_rg).then_some(0.0),
        };
    }

    let nf = n as f64;
    let setu_r5 = rows
        .iter()
        .filter(|r| r.setu_rank.is_some_and(|k| k <= 5))
        .count() as f64
        / nf;
    let setu_mrr = rows
        .iter()
        .map(|r| r.setu_rank.map_or(0.0, |k| 1.0 / k as f64))
        .sum::<f64>()
        / nf;
    let setu_ms: Vec<f64> = rows.iter().map(|r| r.setu_ms).collect();
    let setu_avg_b = rows.iter().map(|r| r.setu_bytes as f64).sum::<f64>() / nf;

    if skip_rg {
        return SummaryMetrics {
            count: n,
            skip_rg: true,
            setu_recall_at_5: round_to(setu_r5 * 100.0, 1),
            rg_recall_at_5: None,
            setu_mrr: round_to(setu_mrr, 3),
            rg_mrr: None,
            setu_p50_ms: round_to(percentile(&setu_ms, 50.0), 2),
            setu_p95_ms: round_to(percentile(&setu_ms, 95.0), 2),
            rg_p50_ms: None,
            rg_p95_ms: None,
            setu_avg_bytes: round_to(setu_avg_b, 1),
            rg_avg_raw_bytes: None,
            rg_avg_capped_bytes: None,
            byte_reduction_vs_raw_pct: None,
            byte_reduction_vs_capped_pct: None,
        };
    }

    let rg_r5 = rows
        .iter()
        .filter(|r| r.rg_rank.is_some_and(|k| k <= 5))
        .count() as f64
        / nf;
    let rg_mrr = rows
        .iter()
        .map(|r| r.rg_rank.map_or(0.0, |k| 1.0 / k as f64))
        .sum::<f64>()
        / nf;
    let rg_ms: Vec<f64> = rows.iter().map(|r| r.rg_ms.unwrap_or(0.0)).collect();
    let rg_avg_raw_b = rows
        .iter()
        .map(|r| r.rg_raw_bytes.unwrap_or(0) as f64)
        .sum::<f64>()
        / nf;
    let rg_avg_cap_b = rows
        .iter()
        .map(|r| r.rg_capped_bytes.unwrap_or(0) as f64)
        .sum::<f64>()
        / nf;
    let red_raw = if rg_avg_raw_b > 0.0 {
        (rg_avg_raw_b - setu_avg_b) / rg_avg_raw_b * 100.0
    } else {
        0.0
    };
    let red_cap = if rg_avg_cap_b > 0.0 {
        (rg_avg_cap_b - setu_avg_b) / rg_avg_cap_b * 100.0
    } else {
        0.0
    };

    SummaryMetrics {
        count: n,
        skip_rg: false,
        setu_recall_at_5: round_to(setu_r5 * 100.0, 1),
        rg_recall_at_5: Some(round_to(rg_r5 * 100.0, 1)),
        setu_mrr: round_to(setu_mrr, 3),
        rg_mrr: Some(round_to(rg_mrr, 3)),
        setu_p50_ms: round_to(percentile(&setu_ms, 50.0), 2),
        setu_p95_ms: round_to(percentile(&setu_ms, 95.0), 2),
        rg_p50_ms: Some(round_to(percentile(&rg_ms, 50.0), 2)),
        rg_p95_ms: Some(round_to(percentile(&rg_ms, 95.0), 2)),
        setu_avg_bytes: round_to(setu_avg_b, 1),
        rg_avg_raw_bytes: Some(round_to(rg_avg_raw_b, 1)),
        rg_avg_capped_bytes: Some(round_to(rg_avg_cap_b, 1)),
        byte_reduction_vs_raw_pct: Some(round_to(red_raw, 1)),
        byte_reduction_vs_capped_pct: Some(round_to(red_cap, 1)),
    }
}

fn map_suite_tool_call<'a>(tool: &'a str, args: &Value) -> (&'a str, Value) {
    let mut mapped = args.as_object().cloned().unwrap_or_default();
    match tool {
        "search_symbols" => {
            mapped.insert("mode".to_string(), Value::String("symbol".to_string()));
            mapped.insert("include_code".to_string(), Value::Bool(false));
            ("search", Value::Object(mapped))
        }
        "search_anchored" => {
            mapped.insert("mode".to_string(), Value::String("anchor".to_string()));
            mapped.insert("include_code".to_string(), Value::Bool(false));
            ("search", Value::Object(mapped))
        }
        other => (other, args.clone()),
    }
}

fn benchmark_repo(
    root: &Path,
    binary: &Path,
    entry: &RepoEntry,
    suite: &Suite,
    skip_rg: bool,
    rg_bin: &str,
) -> Result<RepoReport, String> {
    let repo_path = root
        .join(&entry.path)
        .canonicalize()
        .unwrap_or_else(|_| root.join(&entry.path));
    let files = count_repo_files(&repo_path, !skip_rg, rg_bin);
    let tmp_cache = TempDir::new(&format!("setu_bench_{}", entry.id)).map_err(|e| e.to_string())?;

    let mut client = McpClient::spawn(binary, &repo_path, tmp_cache.path(), 30)?;
    let t_cold = Instant::now();
    client.initialize("setu-tier1-bench")?;
    let _ = client.call_tool("get_repo_map", &serde_json::json!({ "max_tokens": 2000 }))?;
    let cold_index_ms = t_cold.elapsed().as_secs_f64() * 1000.0;
    let index_mib = dir_size_bytes(tmp_cache.path()) as f64 / (1024.0 * 1024.0);

    let (warm_map_text, warm_map_ms) =
        client.call_tool("get_repo_map", &serde_json::json!({ "max_tokens": 2000 }))?;
    let warm_map_bytes = warm_map_text.len();

    let mut query_rows = Vec::with_capacity(suite.queries.len());
    for q in &suite.queries {
        let expected_files: Vec<String> =
            q.expected_files.iter().map(|p| norm_rel_path(p)).collect();
        let line_range = q.expected_line_range.as_deref();
        let (call_name, call_args) = map_suite_tool_call(&q.tool, &q.args);
        let (setu_text, setu_ms) = client.call_tool(call_name, &call_args)?;
        let setu_bytes = setu_text.len();
        let setu_rank = find_setu_rank(&setu_text, &q.tool, &expected_files, line_range);

        let (rg_ms, rg_raw_bytes, rg_capped_bytes, rg_rank) = if skip_rg {
            (None, None, None, None)
        } else {
            let (rg_text, raw_b, cap_b, ms) = run_rg(&repo_path, &q.rg_pattern, q.rg_fixed, rg_bin);
            let rank = find_rg_rank(&rg_text, &expected_files, line_range);
            (Some(round_to(ms, 2)), Some(raw_b), Some(cap_b), rank)
        };

        query_rows.push(QueryRow {
            id: q.id.clone(),
            category: q.category.clone(),
            tool: q.tool.clone(),
            query: q
                .args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            rg_pattern: q.rg_pattern.clone(),
            rg_fixed: q.rg_fixed,
            setu_ms: round_to(setu_ms, 2),
            setu_bytes,
            setu_rank,
            rg_ms,
            rg_raw_bytes,
            rg_capped_bytes,
            rg_rank,
        });
    }
    client.close();

    let row_refs: Vec<&QueryRow> = query_rows.iter().collect();
    let metrics = summarize_queries(&row_refs, skip_rg);

    Ok(RepoReport {
        id: entry.id.clone(),
        ecosystem: entry.ecosystem.clone(),
        commit: entry
            .commit
            .clone()
            .unwrap_or_else(|| "unknown".to_string()),
        files,
        cold_index_ms: round_to(cold_index_ms, 1),
        warm_repo_map_ms: round_to(warm_map_ms, 2),
        warm_repo_map_bytes: warm_map_bytes,
        index_mib: round_to(index_mib, 2),
        metrics,
        queries: query_rows,
    })
}

fn fmt_opt(val: Option<f64>, decimals: usize, suffix: &str) -> String {
    match val {
        Some(v) => format!("{v:.decimals$}{suffix}"),
        None => "n/a".to_string(),
    }
}

fn render_markdown(report: &Tier1Report) -> String {
    let mut lines = vec![
        "# Tier 1 Multi-Language Benchmark Report".to_string(),
        String::new(),
        format!("- Binary: `{}`", report.binary),
        format!("- Timestamp (UTC): `{}`", report.timestamp_utc),
        format!(
            "- `rg` cap: first {RG_CAP_LINES} lines / {} KiB",
            RG_CAP_BYTES / 1024
        ),
    ];
    if report.skip_rg {
        lines.push("- Note: `rg` baseline skipped (`--skip-rg`)".to_string());
    }
    lines.extend([
        String::new(),
        "## Summary by Repository".to_string(),
        String::new(),
        "| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | \
         Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | \
         Avg Bytes (Setu / rg cap / rg raw) |"
            .to_string(),
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
            .to_string(),
    ]);
    for r in &report.repos {
        let m = &r.metrics;
        lines.push(format!(
            "| {} | {} | {} | {:.1} | {:.2} | {:.2} | {:.2} | {} | {:.1}% | {} | {:.3} | {} | \
             {:.0} / {} / {} |",
            r.id,
            r.ecosystem,
            r.files,
            r.cold_index_ms,
            r.warm_repo_map_ms,
            r.index_mib,
            m.setu_p95_ms,
            fmt_opt(m.rg_p95_ms, 2, ""),
            m.setu_recall_at_5,
            fmt_opt(m.rg_recall_at_5, 1, "%"),
            m.setu_mrr,
            fmt_opt(m.rg_mrr, 3, ""),
            m.setu_avg_bytes,
            fmt_opt(m.rg_avg_capped_bytes, 0, ""),
            fmt_opt(m.rg_avg_raw_bytes, 0, ""),
        ));
    }
    let o = &report.overall;
    lines.push(format!(
        "| **overall** | {} repo(s) | - | - | - | - | **{:.2}** | **{}** | **{:.1}%** | **{}** | \
         **{:.3}** | **{}** | **{:.0} / {} / {}** |",
        report.repos.len(),
        o.setu_p95_ms,
        fmt_opt(o.rg_p95_ms, 2, ""),
        o.setu_recall_at_5,
        fmt_opt(o.rg_recall_at_5, 1, "%"),
        o.setu_mrr,
        fmt_opt(o.rg_mrr, 3, ""),
        o.setu_avg_bytes,
        fmt_opt(o.rg_avg_capped_bytes, 0, ""),
        fmt_opt(o.rg_avg_raw_bytes, 0, ""),
    ));
    lines.push(String::new());
    if !report.skip_rg {
        lines.push(format!(
            "Overall byte reduction vs `rg` capped: **{}**; vs `rg` raw: **{}**.",
            fmt_opt(o.byte_reduction_vs_capped_pct, 1, "%"),
            fmt_opt(o.byte_reduction_vs_raw_pct, 1, "%"),
        ));
        lines.push(String::new());
    }
    lines.extend([
        "## Breakdown by Category".to_string(),
        String::new(),
        "| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | \
         Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |"
            .to_string(),
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |".to_string(),
    ]);
    for cat in CATEGORIES {
        let Some(m) = report.by_category.get(cat) else {
            continue;
        };
        if m.count == 0 {
            continue;
        }
        lines.push(format!(
            "| {cat} | {} | {:.2} | {:.2} | {} | {} | {:.1}% | {} | {:.3} | {} | {:.0} / {} / {} |",
            m.count,
            m.setu_p50_ms,
            m.setu_p95_ms,
            fmt_opt(m.rg_p50_ms, 2, ""),
            fmt_opt(m.rg_p95_ms, 2, ""),
            m.setu_recall_at_5,
            fmt_opt(m.rg_recall_at_5, 1, "%"),
            m.setu_mrr,
            fmt_opt(m.rg_mrr, 3, ""),
            m.setu_avg_bytes,
            fmt_opt(m.rg_avg_capped_bytes, 0, ""),
            fmt_opt(m.rg_avg_raw_bytes, 0, ""),
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn resolve_rg_bin(rg_bin_arg: &str) -> Option<String> {
    let candidate = PathBuf::from(rg_bin_arg);
    if candidate.is_file() {
        return Some(
            candidate
                .canonicalize()
                .unwrap_or(candidate)
                .display()
                .to_string(),
        );
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let full = dir.join(rg_bin_arg);
        if full.is_file() {
            return Some(full.display().to_string());
        }
    }
    None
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
    let binary = resolve_path(&root, &args.binary);
    let binary = binary.canonicalize().unwrap_or(binary);
    if !binary.is_file() {
        eprintln!("error: binary not found: {}", binary.display());
        return 2;
    }

    let rg_bin = if args.skip_rg {
        args.rg_bin.clone()
    } else {
        match resolve_rg_bin(&args.rg_bin) {
            Some(p) => p,
            None => {
                eprintln!(
                    "error: ripgrep ({}) not found (pass --rg-bin or --skip-rg)",
                    args.rg_bin
                );
                return 2;
            }
        }
    };

    let manifest = match load_manifest(&root) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let selected: Option<HashSet<String>> = if args.repos == "all" {
        None
    } else {
        Some(
            args.repos
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        )
    };
    let entries: Vec<&RepoEntry> = manifest
        .repos
        .iter()
        .filter(|r| selected.as_ref().is_none_or(|s| s.contains(&r.id)))
        .collect();
    if entries.is_empty() {
        eprintln!("error: no matching repos for --repos {}", args.repos);
        return 2;
    }

    let mut repo_results = Vec::new();
    for entry in entries {
        let repo_path = root.join(&entry.path);
        let suite_path = root.join("bench/suites").join(format!("{}.json", entry.id));
        if !repo_path.is_dir() {
            eprintln!(
                "[skip] {}: repo path missing ({})",
                entry.id,
                repo_path.display()
            );
            continue;
        }
        if !suite_path.is_file() {
            eprintln!(
                "[skip] {}: suite file missing ({})",
                entry.id,
                suite_path.display()
            );
            continue;
        }
        let suite_text = match std::fs::read_to_string(&suite_path) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: failed to read {}: {e}", suite_path.display());
                return 1;
            }
        };
        let suite: Suite = match serde_json::from_str(&suite_text) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: failed to parse {}: {e}", suite_path.display());
                return 1;
            }
        };
        println!("[run] {} ({} queries)...", entry.id, suite.queries.len());
        match benchmark_repo(&root, &binary, entry, &suite, args.skip_rg, &rg_bin) {
            Ok(res) => {
                let m = &res.metrics;
                println!(
                    "[done] {}: cold={:.1}ms setu_p95={:.2}ms rg_p95={}ms \
                     setu_R@5={:.1}% rg_R@5={} setu_MRR={:.3} rg_MRR={}",
                    res.id,
                    res.cold_index_ms,
                    m.setu_p95_ms,
                    fmt_opt(m.rg_p95_ms, 2, ""),
                    m.setu_recall_at_5,
                    fmt_opt(m.rg_recall_at_5, 1, "%"),
                    m.setu_mrr,
                    fmt_opt(m.rg_mrr, 3, ""),
                );
                repo_results.push(res);
            }
            Err(e) => {
                eprintln!("error: benchmark failed for {}: {e}", entry.id);
                return 1;
            }
        }
    }

    if repo_results.is_empty() {
        eprintln!("error: no repositories were benchmarked");
        return 1;
    }

    let all_rows: Vec<&QueryRow> = repo_results.iter().flat_map(|r| r.queries.iter()).collect();
    let mut by_category = std::collections::BTreeMap::new();
    for cat in CATEGORIES {
        let cat_rows: Vec<&QueryRow> = all_rows
            .iter()
            .copied()
            .filter(|r| r.category == cat)
            .collect();
        by_category.insert(cat.to_string(), summarize_queries(&cat_rows, args.skip_rg));
    }

    let report = Tier1Report {
        binary: binary.display().to_string(),
        timestamp_utc: utc_timestamp(),
        skip_rg: args.skip_rg,
        overall: summarize_queries(&all_rows, args.skip_rg),
        repos: repo_results,
        by_category,
    };

    let out_dir = resolve_path(&root, &args.out_dir);
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("error: failed to create {}: {e}", out_dir.display());
        return 1;
    }
    let json_path = out_dir.join("tier1_latest.json");
    let md_path = out_dir.join("tier1_latest.md");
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
    println!("wrote {} and {}", json_path.display(), md_path.display());
    0
}
