#!/usr/bin/env python3
"""Tier 1 benchmark runner comparing Setu MCP tools against ripgrep (rg)."""

import argparse
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_PATH = ROOT / "bench" / "repos.json"
SUITES_DIR = ROOT / "bench" / "suites"

RG_CAP_LINES = 50
RG_CAP_BYTES = 16 * 1024
MRR_TOP_K = 20

# Matches Setu output lines:
#   search_symbols:  [sym:42] src/mcp/tools.rs:274-312 (function, exact) ...
#   search_anchored: [error_msg] src/mcp/tools.rs:229 owner=... "..."
SETU_SYM_RE = re.compile(r"^\[sym:\d+\]\s+(.+?):(\d+)(?:-\d+)?\s+")
SETU_ANCHOR_RE = re.compile(r"^\[[^\]]+\]\s+(.+?):(\d+)\s+")
# Matches rg output lines:
#   src/mcp/tools.rs:274:fn parse_inspect_args(...)
RG_LINE_RE = re.compile(r"^(.+?):(\d+):")

CATEGORIES = ("exact_symbol", "prefix_symbol", "nl_concept", "trigram_substring", "anchored")


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    sorted_vals = sorted(values)
    idx = (len(sorted_vals) - 1) * (p / 100.0)
    lo = int(idx)
    hi = min(lo + 1, len(sorted_vals) - 1)
    frac = idx - lo
    return sorted_vals[lo] + (sorted_vals[hi] - sorted_vals[lo]) * frac


def dir_size_bytes(path: Path) -> int:
    total = 0
    for dirpath, _dirnames, filenames in os.walk(path):
        for name in filenames:
            try:
                total += (Path(dirpath) / name).stat().st_size
            except OSError:
                pass
    return total


def count_repo_files(repo_path: Path, has_rg: bool, rg_bin: str = "rg") -> int:
    if has_rg:
        res = subprocess.run(
            [rg_bin, "--files"],
            cwd=str(repo_path),
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode == 0:
            return sum(1 for line in res.stdout.splitlines() if line.strip())
    res = subprocess.run(
        ["git", "ls-files"],
        cwd=str(repo_path),
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode == 0:
        return sum(1 for line in res.stdout.splitlines() if line.strip())
    return sum(1 for p in repo_path.rglob("*") if p.is_file())


def norm_rel_path(path: str) -> str:
    return path.replace("\\", "/").removeprefix("./")


def matches_expected(
    file_path: str,
    line_1based: int,
    expected_files: list[str],
    expected_line_range: list[int] | None,
) -> bool:
    norm = norm_rel_path(file_path)
    if norm not in expected_files:
        return False
    if expected_line_range and len(expected_line_range) == 2:
        lo, hi = expected_line_range
        return lo <= line_1based <= hi
    return True


def find_setu_rank(
    text: str,
    tool: str,
    expected_files: list[str],
    expected_line_range: list[int] | None,
) -> int | None:
    pattern = SETU_SYM_RE if tool == "search_symbols" else SETU_ANCHOR_RE
    rank = 0
    for raw_line in text.splitlines():
        m = pattern.match(raw_line)
        if not m:
            continue
        rank += 1
        if rank > MRR_TOP_K:
            return None
        file_path, line_str = m.group(1), m.group(2)
        if matches_expected(file_path, int(line_str), expected_files, expected_line_range):
            return rank
    return None


def find_rg_rank(
    stdout: str,
    expected_files: list[str],
    expected_line_range: list[int] | None,
) -> int | None:
    rank = 0
    for raw_line in stdout.splitlines():
        m = RG_LINE_RE.match(raw_line)
        if not m:
            continue
        rank += 1
        if rank > MRR_TOP_K:
            return None
        file_path, line_str = m.group(1), m.group(2)
        if matches_expected(file_path, int(line_str), expected_files, expected_line_range):
            return rank
    return None


def cap_rg_output(stdout_bytes: bytes) -> int:
    lines = stdout_bytes.splitlines(keepends=True)
    capped = b"".join(lines[:RG_CAP_LINES])
    return min(len(capped), RG_CAP_BYTES)


class McpClient:
    """Minimal line-delimited JSON-RPC stdio client for Setu MCP server."""

    def __init__(self, binary: Path, repo_root: Path, cache_dir: Path, idle_secs: int = 30) -> None:
        self.proc = subprocess.Popen(
            [
                str(binary),
                "serve",
                "--root",
                str(repo_root),
                "--cache-dir",
                str(cache_dir),
                "--idle-secs",
                str(idle_secs),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            bufsize=1,
        )
        self._next_id = 1

    def _send(self, payload: dict[str, Any]) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()

    def _recv_for_id(self, target_id: int) -> dict[str, Any]:
        assert self.proc.stdout is not None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                stderr_tail = ""
                if self.proc.stderr is not None:
                    stderr_tail = self.proc.stderr.read()[-800:]
                raise RuntimeError(f"MCP server closed stdout unexpectedly. stderr: {stderr_tail}")
            line = line.strip()
            if not line:
                continue
            msg = json.loads(line)
            if msg.get("id") == target_id:
                if "error" in msg:
                    raise RuntimeError(f"MCP JSON-RPC error: {msg['error']}")
                return msg

    def request(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        req_id = self._next_id
        self._next_id += 1
        payload: dict[str, Any] = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)
        return self._recv_for_id(req_id)

    def notify(self, method: str, params: dict[str, Any] | None = None) -> None:
        payload: dict[str, Any] = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            payload["params"] = params
        self._send(payload)

    def call_tool(self, name: str, args: dict[str, Any]) -> tuple[str, float]:
        t0 = time.perf_counter()
        resp = self.request("tools/call", {"name": name, "arguments": args})
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        result = resp.get("result", {})
        if result.get("isError"):
            content = result.get("content", [])
            msg = content[0].get("text", "") if content else "unknown error"
            raise RuntimeError(f"tool {name} returned error: {msg}")
        content = result.get("content", [])
        text = "\n".join(c.get("text", "") for c in content if c.get("type") == "text")
        return text, elapsed_ms

    def close(self) -> None:
        if self.proc.poll() is None:
            try:
                if self.proc.stdin is not None:
                    self.proc.stdin.close()
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(timeout=3)


def run_rg(
    repo_path: Path, pattern: str, fixed: bool, rg_bin: str = "rg"
) -> tuple[str, int, int, float]:
    cmd = [rg_bin, "--line-number", "--no-heading", "--smart-case"]
    if fixed:
        cmd.append("-F")
    cmd.append(pattern)

    t0 = time.perf_counter()
    res = subprocess.run(
        cmd,
        cwd=str(repo_path),
        capture_output=True,
        check=False,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    stdout_bytes = res.stdout or b""
    stdout_text = stdout_bytes.decode("utf-8", errors="replace")
    raw_bytes = len(stdout_bytes)
    capped_bytes = cap_rg_output(stdout_bytes)
    return stdout_text, raw_bytes, capped_bytes, elapsed_ms


def summarize_queries(rows: list[dict[str, Any]], skip_rg: bool = False) -> dict[str, Any]:
    n = len(rows)
    if n == 0:
        return {
            "count": 0,
            "skip_rg": skip_rg,
            "setu_recall_at_5": 0.0,
            "rg_recall_at_5": None if skip_rg else 0.0,
            "setu_mrr": 0.0,
            "rg_mrr": None if skip_rg else 0.0,
            "setu_p50_ms": 0.0,
            "setu_p95_ms": 0.0,
            "rg_p50_ms": None if skip_rg else 0.0,
            "rg_p95_ms": None if skip_rg else 0.0,
            "setu_avg_bytes": 0.0,
            "rg_avg_raw_bytes": None if skip_rg else 0.0,
            "rg_avg_capped_bytes": None if skip_rg else 0.0,
            "byte_reduction_vs_raw_pct": None if skip_rg else 0.0,
            "byte_reduction_vs_capped_pct": None if skip_rg else 0.0,
        }

    setu_r5 = sum(1 for r in rows if r["setu_rank"] is not None and r["setu_rank"] <= 5) / n
    setu_mrr = statistics.fmean(1.0 / r["setu_rank"] if r["setu_rank"] else 0.0 for r in rows)
    setu_ms = [r["setu_ms"] for r in rows]
    setu_avg_b = statistics.fmean(r["setu_bytes"] for r in rows)

    if skip_rg:
        return {
            "count": n,
            "skip_rg": True,
            "setu_recall_at_5": round(setu_r5 * 100.0, 1),
            "rg_recall_at_5": None,
            "setu_mrr": round(setu_mrr, 3),
            "rg_mrr": None,
            "setu_p50_ms": round(percentile(setu_ms, 50), 2),
            "setu_p95_ms": round(percentile(setu_ms, 95), 2),
            "rg_p50_ms": None,
            "rg_p95_ms": None,
            "setu_avg_bytes": round(setu_avg_b, 1),
            "rg_avg_raw_bytes": None,
            "rg_avg_capped_bytes": None,
            "byte_reduction_vs_raw_pct": None,
            "byte_reduction_vs_capped_pct": None,
        }

    rg_r5 = sum(1 for r in rows if r["rg_rank"] is not None and r["rg_rank"] <= 5) / n
    rg_mrr = statistics.fmean(1.0 / r["rg_rank"] if r["rg_rank"] else 0.0 for r in rows)
    rg_ms = [r["rg_ms"] for r in rows]
    rg_avg_raw_b = statistics.fmean(r["rg_raw_bytes"] for r in rows)
    rg_avg_cap_b = statistics.fmean(r["rg_capped_bytes"] for r in rows)
    red_raw = ((rg_avg_raw_b - setu_avg_b) / rg_avg_raw_b * 100.0) if rg_avg_raw_b > 0 else 0.0
    red_cap = ((rg_avg_cap_b - setu_avg_b) / rg_avg_cap_b * 100.0) if rg_avg_cap_b > 0 else 0.0

    return {
        "count": n,
        "skip_rg": False,
        "setu_recall_at_5": round(setu_r5 * 100.0, 1),
        "rg_recall_at_5": round(rg_r5 * 100.0, 1),
        "setu_mrr": round(setu_mrr, 3),
        "rg_mrr": round(rg_mrr, 3),
        "setu_p50_ms": round(percentile(setu_ms, 50), 2),
        "setu_p95_ms": round(percentile(setu_ms, 95), 2),
        "rg_p50_ms": round(percentile(rg_ms, 50), 2),
        "rg_p95_ms": round(percentile(rg_ms, 95), 2),
        "setu_avg_bytes": round(setu_avg_b, 1),
        "rg_avg_raw_bytes": round(rg_avg_raw_b, 1),
        "rg_avg_capped_bytes": round(rg_avg_cap_b, 1),
        "byte_reduction_vs_raw_pct": round(red_raw, 1),
        "byte_reduction_vs_capped_pct": round(red_cap, 1),
    }


def benchmark_repo(
    binary: Path,
    entry: dict[str, Any],
    suite: dict[str, Any],
    skip_rg: bool,
    rg_bin: str = "rg",
) -> dict[str, Any]:
    repo_id = entry["id"]
    repo_path = (ROOT / entry["path"]).resolve()
    files = count_repo_files(repo_path, has_rg=not skip_rg, rg_bin=rg_bin)
    tmp_cache = Path(tempfile.mkdtemp(prefix=f"setu_bench_{repo_id}_"))

    client: McpClient | None = None
    query_rows: list[dict[str, Any]] = []
    try:
        client = McpClient(binary, repo_path, tmp_cache, idle_secs=30)

        t_cold = time.perf_counter()
        client.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "setu-tier1-bench", "version": "1.0"},
            },
        )
        client.notify("notifications/initialized")
        cold_map_text, _ = client.call_tool("get_repo_map", {"max_tokens": 2000})
        cold_index_ms = (time.perf_counter() - t_cold) * 1000.0
        index_mib = dir_size_bytes(tmp_cache) / (1024.0 * 1024.0)

        warm_map_text, warm_map_ms = client.call_tool("get_repo_map", {"max_tokens": 2000})
        warm_map_bytes = len(warm_map_text.encode("utf-8"))
        _ = cold_map_text

        for q in suite["queries"]:
            expected_files = [norm_rel_path(p) for p in q["expected_files"]]
            expected_line_range = q.get("expected_line_range")

            setu_text, setu_ms = client.call_tool(q["tool"], q["args"])
            setu_bytes = len(setu_text.encode("utf-8"))
            setu_rank = find_setu_rank(setu_text, q["tool"], expected_files, expected_line_range)

            if skip_rg:
                rg_raw_bytes = None
                rg_capped_bytes = None
                rg_ms = None
                rg_rank = None
            else:
                rg_text, rg_raw_bytes, rg_capped_bytes, rg_ms = run_rg(
                    repo_path, q["rg_pattern"], bool(q.get("rg_fixed", False)), rg_bin=rg_bin
                )
                rg_rank = find_rg_rank(rg_text, expected_files, expected_line_range)

            query_rows.append(
                {
                    "id": q["id"],
                    "category": q["category"],
                    "tool": q["tool"],
                    "query": q["args"].get("query", ""),
                    "rg_pattern": q["rg_pattern"],
                    "rg_fixed": bool(q.get("rg_fixed", False)),
                    "setu_ms": round(setu_ms, 2),
                    "setu_bytes": setu_bytes,
                    "setu_rank": setu_rank,
                    "rg_ms": round(rg_ms, 2) if rg_ms is not None else None,
                    "rg_raw_bytes": rg_raw_bytes,
                    "rg_capped_bytes": rg_capped_bytes,
                    "rg_rank": rg_rank,
                }
            )
    finally:
        if client is not None:
            client.close()
        shutil.rmtree(tmp_cache, ignore_errors=True)

    return {
        "id": repo_id,
        "ecosystem": entry["ecosystem"],
        "commit": entry.get("commit", "unknown"),
        "files": files,
        "cold_index_ms": round(cold_index_ms, 1),
        "warm_repo_map_ms": round(warm_map_ms, 2),
        "warm_repo_map_bytes": warm_map_bytes,
        "index_mib": round(index_mib, 2),
        "metrics": summarize_queries(query_rows, skip_rg=skip_rg),
        "queries": query_rows,
    }


def fmt_opt(val: float | None, fmt: str, suffix: str = "") -> str:
    return "n/a" if val is None else f"{val:{fmt}}{suffix}"


def render_markdown(report: dict[str, Any]) -> str:
    lines: list[str] = []
    lines.append("# Tier 1 Multi-Language Benchmark Report")
    lines.append("")
    lines.append(f"- Binary: `{report['binary']}`")
    lines.append(f"- Timestamp (UTC): `{report['timestamp_utc']}`")
    lines.append(f"- `rg` cap: first {RG_CAP_LINES} lines / {RG_CAP_BYTES // 1024} KiB")
    if report.get("skip_rg"):
        lines.append("- Note: `rg` baseline skipped (`--skip-rg`)")
    lines.append("")
    lines.append("## Summary by Repository")
    lines.append("")
    lines.append(
        "| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | "
        "Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | "
        "Avg Bytes (Setu / rg cap / rg raw) |"
    )
    lines.append(
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
    )
    for r in report["repos"]:
        m = r["metrics"]
        lines.append(
            f"| {r['id']} | {r['ecosystem']} | {r['files']} | {r['cold_index_ms']:.1f} | "
            f"{r['warm_repo_map_ms']:.2f} | {r['index_mib']:.2f} | "
            f"{m['setu_p95_ms']:.2f} | {fmt_opt(m['rg_p95_ms'], '.2f')} | "
            f"{m['setu_recall_at_5']:.1f}% | {fmt_opt(m['rg_recall_at_5'], '.1f', '%')} | "
            f"{m['setu_mrr']:.3f} | {fmt_opt(m['rg_mrr'], '.3f')} | "
            f"{m['setu_avg_bytes']:.0f} / {fmt_opt(m['rg_avg_capped_bytes'], '.0f')} / "
            f"{fmt_opt(m['rg_avg_raw_bytes'], '.0f')} |"
        )
    overall = report["overall"]
    lines.append(
        f"| **overall** | {len(report['repos'])} repo(s) | - | - | - | - | "
        f"**{overall['setu_p95_ms']:.2f}** | **{fmt_opt(overall['rg_p95_ms'], '.2f')}** | "
        f"**{overall['setu_recall_at_5']:.1f}%** | **{fmt_opt(overall['rg_recall_at_5'], '.1f', '%')}** | "
        f"**{overall['setu_mrr']:.3f}** | **{fmt_opt(overall['rg_mrr'], '.3f')}** | "
        f"**{overall['setu_avg_bytes']:.0f} / {fmt_opt(overall['rg_avg_capped_bytes'], '.0f')} / "
        f"{fmt_opt(overall['rg_avg_raw_bytes'], '.0f')}** |"
    )
    lines.append("")
    if not report.get("skip_rg"):
        lines.append(
            f"Overall byte reduction vs `rg` capped: **{overall['byte_reduction_vs_capped_pct']:.1f}%**; "
            f"vs `rg` raw: **{overall['byte_reduction_vs_raw_pct']:.1f}%**."
        )
        lines.append("")
    lines.append("## Breakdown by Category")
    lines.append("")
    lines.append(
        "| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | "
        "Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |"
    )
    lines.append(
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
    )
    for cat, m in report["by_category"].items():
        if m["count"] == 0:
            continue
        lines.append(
            f"| {cat} | {m['count']} | {m['setu_p50_ms']:.2f} | {m['setu_p95_ms']:.2f} | "
            f"{fmt_opt(m['rg_p50_ms'], '.2f')} | {fmt_opt(m['rg_p95_ms'], '.2f')} | "
            f"{m['setu_recall_at_5']:.1f}% | {fmt_opt(m['rg_recall_at_5'], '.1f', '%')} | "
            f"{m['setu_mrr']:.3f} | {fmt_opt(m['rg_mrr'], '.3f')} | "
            f"{m['setu_avg_bytes']:.0f} / {fmt_opt(m['rg_avg_capped_bytes'], '.0f')} / "
            f"{fmt_opt(m['rg_avg_raw_bytes'], '.0f')} |"
        )
    lines.append("")
    return "\n".join(lines)


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Run Tier 1 Setu vs rg benchmark")
    parser.add_argument(
        "--repos",
        default="all",
        help="Comma-separated repo IDs or 'all' (default: all)",
    )
    parser.add_argument(
        "--binary",
        default="./target/release/setu",
        help="Path to Setu release binary (default: ./target/release/setu)",
    )
    parser.add_argument(
        "--out-dir",
        default="bench/results",
        help="Output directory for JSON/MD reports (default: bench/results)",
    )
    parser.add_argument(
        "--skip-rg",
        action="store_true",
        help="Run Setu measurements only when ripgrep (rg) is unavailable",
    )
    parser.add_argument(
        "--rg-bin",
        default="rg",
        help="Path or command name for ripgrep binary (default: rg)",
    )
    return parser.parse_args()


def resolve_rg_bin(rg_bin_arg: str) -> str | None:
    candidate = Path(rg_bin_arg)
    if candidate.is_file() and os.access(candidate, os.X_OK):
        return str(candidate.resolve())
    return shutil.which(rg_bin_arg)


def main() -> int:
    args = parse_args()
    binary = (ROOT / args.binary).resolve() if not Path(args.binary).is_absolute() else Path(args.binary)
    if not binary.is_file():
        print(f"error: binary not found: {binary}", file=sys.stderr)
        return 2

    rg_bin = args.rg_bin
    if not args.skip_rg:
        resolved_rg = resolve_rg_bin(args.rg_bin)
        if resolved_rg is None:
            print(
                f"error: ripgrep ({args.rg_bin}) not found (pass --rg-bin or --skip-rg)",
                file=sys.stderr,
            )
            return 2
        rg_bin = resolved_rg

    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    selected = None if args.repos == "all" else {r.strip() for r in args.repos.split(",") if r.strip()}
    entries = [r for r in manifest["repos"] if selected is None or r["id"] in selected]
    if not entries:
        print(f"error: no matching repos for --repos {args.repos}", file=sys.stderr)
        return 2

    repo_results: list[dict[str, Any]] = []
    all_rows: list[dict[str, Any]] = []
    for entry in entries:
        repo_id = entry["id"]
        repo_path = (ROOT / entry["path"]).resolve()
        suite_path = SUITES_DIR / f"{repo_id}.json"
        if not repo_path.is_dir():
            print(f"[skip] {repo_id}: repo path missing ({repo_path})", file=sys.stderr)
            continue
        if not suite_path.is_file():
            print(f"[skip] {repo_id}: suite file missing ({suite_path})", file=sys.stderr)
            continue

        suite = json.loads(suite_path.read_text(encoding="utf-8"))
        print(f"[run] {repo_id} ({len(suite['queries'])} queries)...", flush=True)
        res = benchmark_repo(binary, entry, suite, skip_rg=args.skip_rg, rg_bin=rg_bin)
        repo_results.append(res)
        all_rows.extend(res["queries"])
        m = res["metrics"]
        print(
            f"[done] {repo_id}: cold={res['cold_index_ms']:.1f}ms "
            f"setu_p95={m['setu_p95_ms']:.2f}ms rg_p95={fmt_opt(m['rg_p95_ms'], '.2f')}ms "
            f"setu_R@5={m['setu_recall_at_5']:.1f}% rg_R@5={fmt_opt(m['rg_recall_at_5'], '.1f', '%')} "
            f"setu_MRR={m['setu_mrr']:.3f} rg_MRR={fmt_opt(m['rg_mrr'], '.3f')}"
        )

    if not repo_results:
        print("error: no repositories were benchmarked", file=sys.stderr)
        return 1

    by_category = {
        cat: summarize_queries([r for r in all_rows if r["category"] == cat], skip_rg=args.skip_rg)
        for cat in CATEGORIES
    }
    report = {
        "binary": str(binary),
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "skip_rg": args.skip_rg,
        "repos": repo_results,
        "overall": summarize_queries(all_rows, skip_rg=args.skip_rg),
        "by_category": by_category,
    }

    out_dir = (ROOT / args.out_dir).resolve() if not Path(args.out_dir).is_absolute() else Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    json_path = out_dir / "tier1_latest.json"
    md_path = out_dir / "tier1_latest.md"
    json_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    md_path.write_text(render_markdown(report), encoding="utf-8")
    print(f"wrote {json_path} and {md_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
