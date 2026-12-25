#!/usr/bin/env python3
"""Tier 2 Live Agent A/B Harness (`agy -p` / `opencode`) for Setu MCP.

Runs a compact cold-start suite twice per task:
  - Arm A (Baseline): Setu MCP removed/disabled from the target repo config.
  - Arm B (+ Setu):   Setu MCP attached via `./target/release/setu serve`.

Captures real harness token usage (including MCP schema overhead), turns,
tool-call breakdowns, unique files read, duration, accuracy, and full
compact tool traces for side-by-side comparison.

Pure Python 3 standard library only.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
from typing import Any, Iterator

SETU_TOOL_NAMES = frozenset({
    "get_repo_map",
    "search_symbols",
    "search_anchored",
    "inspect_symbol",
})

GREP_TOOL_NAMES = frozenset({
    "grep_search",
    "find_by_name",
    "grep",
    "ripgrep",
    "rg",
    "glob",
    "search",
})

FILE_READ_TOOL_NAMES = frozenset({
    "view_file",
    "read_file",
    "read",
    "sed_file",
    "list_dir",
})

_GREP_CMD_RE = re.compile(r"\b(rg|grep|git\s+grep|ag|ack)\b")
_FILE_ARG_KEYS = ("AbsolutePath", "Path", "TargetFile", "file_path", "path", "file", "DirectoryPath")
_QUERY_ARG_KEYS = ("Query", "query", "Pattern", "pattern", "CommandLine", "command", "name", "Name")


@dataclass
class TraceEntry:
    step: int
    tool: str
    category: str
    target: str


@dataclass
class ArmResult:
    arm: str
    task_id: str
    repo_id: str
    status: str
    accuracy: str
    matched_checks: list[str] = field(default_factory=list)
    missing_checks: list[str] = field(default_factory=list)
    input_tokens: int = 0
    output_tokens: int = 0
    thinking_tokens: int = 0
    cache_read_tokens: int = 0
    total_tokens: int = 0
    num_turns: int = 0
    tool_calls_total: int = 0
    setu_calls: int = 0
    grep_or_rg_calls: int = 0
    file_read_calls: int = 0
    other_calls: int = 0
    unique_files_read: int = 0
    unique_files_list: list[str] = field(default_factory=list)
    duration_seconds: float = 0.0
    conversation_id: str = ""
    builtin_tools_count: int = 0
    setu_mcp_configured: bool = False
    setu_tool_seen_in_trace: bool = False
    trace: list[TraceEntry] = field(default_factory=list)
    response_preview: str = ""
    error: str = ""


@dataclass
class TaskResult:
    task_id: str
    category: str
    repo_id: str
    arm_a: ArmResult
    arm_b: ArmResult


def _compact_str(value: Any, limit: int = 90) -> str:
    text = str(value).replace("\n", " ").replace("\r", " ").strip()
    text = re.sub(r"\s+", " ", text)
    if len(text) <= limit:
        return text
    return text[: limit - 3] + "..."


def _parse_json_if_str(value: Any) -> Any:
    if isinstance(value, str):
        stripped = value.strip()
        if stripped.startswith("{") and stripped.endswith("}"):
            try:
                return json.loads(stripped)
            except json.JSONDecodeError:
                return value
    return value


def _extract_file_target(args: dict[str, Any], repo_root: Path) -> str | None:
    for key in _FILE_ARG_KEYS:
        val = args.get(key)
        if isinstance(val, str) and val.strip():
            raw = val.strip()
            try:
                p = Path(raw)
                if p.is_absolute():
                    try:
                        return str(p.relative_to(repo_root))
                    except ValueError:
                        return raw
            except OSError:
                pass
            return raw
    return None


def _classify_tool_call(
    tool_name: str,
    args: dict[str, Any],
    repo_root: Path,
) -> tuple[str, str, str, str | None]:
    """Return (display_name, category, target_summary, file_read_path)."""
    raw_name = tool_name.strip()
    lower = raw_name.lower()

    if lower == "call_mcp_tool":
        server = str(args.get("ServerName") or args.get("server_name") or "").strip()
        inner = str(args.get("ToolName") or args.get("tool_name") or "").strip()
        inner_args = _parse_json_if_str(args.get("Arguments") or args.get("arguments") or {})
        if not isinstance(inner_args, dict):
            inner_args = {}
        if server.lower() == "setu" or inner in SETU_TOOL_NAMES:
            display = f"setu:{inner}" if inner else "setu:mcp"
            target = _summarize_args(inner_args, repo_root)
            return display, "setu", target, None
        display = f"{server}:{inner}" if server and inner else (inner or raw_name)
        return display, "other", _summarize_args(inner_args, repo_root), None

    if lower in SETU_TOOL_NAMES:
        return f"setu:{raw_name}", "setu", _summarize_args(args, repo_root), None

    # Handle MCP names prefixed like "mcp__setu__search_symbols" or "setu_search_symbols".
    for st in SETU_TOOL_NAMES:
        if lower.endswith(f"__{st}") or lower == f"setu.{st}":
            return f"setu:{st}", "setu", _summarize_args(args, repo_root), None

    if lower in GREP_TOOL_NAMES:
        return raw_name, "grep", _summarize_args(args, repo_root), None

    if lower in FILE_READ_TOOL_NAMES:
        fp = _extract_file_target(args, repo_root)
        target = _compact_str(fp) if fp else _summarize_args(args, repo_root)
        return raw_name, "file_read", target, fp

    if lower in ("run_command", "bash", "shell", "execute_command"):
        cmd = str(args.get("CommandLine") or args.get("command") or "").strip()
        if _GREP_CMD_RE.search(cmd):
            return raw_name, "grep", _compact_str(cmd), None
        return raw_name, "other", _compact_str(cmd), None

    return raw_name, "other", _summarize_args(args, repo_root), None


def _summarize_args(args: dict[str, Any], repo_root: Path) -> str:
    if not args:
        return ""
    fp = _extract_file_target(args, repo_root)
    if fp and ("StartLine" in args or "EndLine" in args):
        s = args.get("StartLine", "")
        e = args.get("EndLine", "")
        return _compact_str(f"{fp}:{s}-{e}")
    for key in _QUERY_ARG_KEYS:
        val = args.get(key)
        if isinstance(val, str) and val.strip():
            if fp and key not in ("Path", "AbsolutePath"):
                return _compact_str(f"{val} ({fp})")
            return _compact_str(val)
    if fp:
        return _compact_str(fp)
    if "symbol_id" in args:
        return f"symbol_id={args['symbol_id']}"
    first_pairs = [f"{k}={v}" for k, v in list(args.items())[:2]]
    return _compact_str(", ".join(first_pairs))


def _score_accuracy(response_text: str, task: dict[str, Any]) -> tuple[str, list[str], list[str]]:
    lower_resp = response_text.lower()
    checks: list[str] = []
    for ef in task.get("expected_files", []):
        checks.append(ef)
    for es in task.get("expected_substrings", []):
        if es not in checks:
            checks.append(es)

    matched: list[str] = []
    missing: list[str] = []
    for item in checks:
        if item.lower() in lower_resp:
            matched.append(item)
        else:
            missing.append(item)

    accuracy = "PASS" if not missing else "FAIL"
    return accuracy, matched, missing


@contextmanager
def _isolate_mcp_config(
    harness: str,
    repo_path: Path,
    enable_setu: bool,
    binary_path: Path,
    cache_dir: Path,
) -> Iterator[None]:
    """Ensure Arm A never sees Setu MCP and Arm B always sees Setu MCP.

    Backs up any existing project MCP config outside `bench_repos/` and
    restores it cleanly on exit so no temporary files linger.
    """
    if harness == "agy":
        config_dir = repo_path / ".agents"
        config_file = config_dir / "mcp_config.json"
        dir_existed = config_dir.exists()
        file_existed = config_file.exists()
        backup_dir = Path(tempfile.mkdtemp(prefix="setu_tier2_bak_"))
        backup_file = backup_dir / "mcp_config.json"

        try:
            if file_existed:
                shutil.copy2(config_file, backup_file)

            if enable_setu:
                config_dir.mkdir(parents=True, exist_ok=True)
                payload = {
                    "mcpServers": {
                        "setu": {
                            "command": str(binary_path.resolve()),
                            "args": [
                                "serve",
                                "--root",
                                str(repo_path.resolve()),
                                "--cache-dir",
                                str(cache_dir.resolve()),
                                "--idle-secs",
                                "30",
                            ],
                        }
                    }
                }
                config_file.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
            else:
                if file_existed:
                    config_file.unlink()
            yield
        finally:
            try:
                if file_existed and backup_file.exists():
                    config_dir.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(backup_file, config_file)
                elif config_file.exists():
                    config_file.unlink()
                if not dir_existed and config_dir.exists():
                    try:
                        config_dir.rmdir()
                    except OSError:
                        pass
            finally:
                shutil.rmtree(backup_dir, ignore_errors=True)
        return

    # opencode harness
    config_file = repo_path / "opencode.json"
    file_existed = config_file.exists()
    backup_dir = Path(tempfile.mkdtemp(prefix="setu_tier2_oc_bak_"))
    backup_file = backup_dir / "opencode.json"

    try:
        if file_existed:
            shutil.copy2(config_file, backup_file)

        if enable_setu:
            existing: dict[str, Any] = {}
            if file_existed:
                try:
                    existing = json.loads(config_file.read_text(encoding="utf-8"))
                except json.JSONDecodeError:
                    existing = {}
            mcp = dict(existing.get("mcp") or {})
            mcp["setu"] = {
                "type": "local",
                "command": [
                    str(binary_path.resolve()),
                    "serve",
                    "--root",
                    str(repo_path.resolve()),
                    "--cache-dir",
                    str(cache_dir.resolve()),
                    "--idle-secs",
                    "30",
                ],
                "enabled": True,
            }
            existing["mcp"] = mcp
            config_file.write_text(json.dumps(existing, indent=2) + "\n", encoding="utf-8")
        else:
            if file_existed:
                try:
                    existing = json.loads(config_file.read_text(encoding="utf-8"))
                    mcp = dict(existing.get("mcp") or {})
                    mcp.pop("setu", None)
                    existing["mcp"] = mcp
                    config_file.write_text(json.dumps(existing, indent=2) + "\n", encoding="utf-8")
                except json.JSONDecodeError:
                    config_file.unlink()
        yield
    finally:
        try:
            if file_existed and backup_file.exists():
                shutil.copy2(backup_file, config_file)
            elif config_file.exists():
                config_file.unlink()
        finally:
            shutil.rmtree(backup_dir, ignore_errors=True)


def _extract_tool_from_step(step: dict[str, Any]) -> tuple[str, dict[str, Any]] | None:
    """Extract (tool_name, args_dict) from an agy stream-json step_update object."""
    # `agy` stream-json uses step_type="tool" with tool_info.{name, parameters}.
    ti = step.get("tool_info")
    if isinstance(ti, dict):
        name = ti.get("name") or step.get("tool_name") or step.get("name") or ""
        args = ti.get("parameters") or ti.get("arguments") or ti.get("args") or ti.get("input") or {}
        args = _parse_json_if_str(args)
        if name:
            return str(name), args if isinstance(args, dict) else {}

    # Direct tool_call nested object
    tc = step.get("tool_call") or step.get("toolCall")
    if isinstance(tc, dict):
        name = tc.get("name") or tc.get("tool_name") or tc.get("toolName") or ""
        args = tc.get("parameters") or tc.get("arguments") or tc.get("args") or tc.get("input") or {}
        args = _parse_json_if_str(args)
        if name:
            return str(name), args if isinstance(args, dict) else {}

    # Top-level tool_name / step_type=tool_call|tool
    step_type = str(step.get("step_type") or "").lower()
    if step_type in ("tool", "tool_call", "tool_use", "function_call") or "tool_name" in step:
        name = step.get("tool_name") or step.get("name") or ""
        args = (
            step.get("parameters")
            or step.get("tool_input")
            or step.get("arguments")
            or step.get("args")
            or step.get("input")
            or {}
        )
        args = _parse_json_if_str(args)
        if name:
            return str(name), args if isinstance(args, dict) else {}

    return None


def _parse_agy_stream(
    stdout_text: str,
    repo_root: Path,
    res: ArmResult,
) -> str:
    """Parse `agy -p --output-format stream-json` NDJSON output into `res`."""
    response_chunks: list[str] = []
    final_response = ""
    seen_step_tools: set[Any] = set()
    unique_files: list[str] = []
    unique_files_set: set[str] = set()

    for line in stdout_text.splitlines():
        line = line.strip()
        if not line or not line.startswith("{"):
            continue
        try:
            evt = json.loads(line)
        except json.JSONDecodeError:
            continue

        evt_type = evt.get("event")
        if evt_type == "init":
            init_obj = evt.get("init") or {}
            tools = init_obj.get("tools") or []
            if isinstance(tools, list):
                res.builtin_tools_count = len(tools)
            cid = evt.get("conversation_id") or ""
            if cid:
                res.conversation_id = str(cid)

        elif evt_type == "step_update":
            step = evt.get("step_update") or {}
            step_idx = step.get("step_index")
            state = str(step.get("state") or "").upper()
            step_type = str(step.get("step_type") or "")

            delta = step.get("text_delta")
            if isinstance(delta, str) and delta:
                response_chunks.append(delta)

            extracted = _extract_tool_from_step(step)
            if extracted is not None:
                # Avoid double-counting ACTIVE + DONE updates for the same step_index.
                dedup_key = (step_idx, extracted[0], json.dumps(extracted[1], sort_keys=True))
                if dedup_key not in seen_step_tools:
                    seen_step_tools.add(dedup_key)
                    display, cat, target, fp = _classify_tool_call(
                        extracted[0], extracted[1], repo_root
                    )
                    res.trace.append(
                        TraceEntry(
                            step=len(res.trace) + 1,
                            tool=display,
                            category=cat,
                            target=target,
                        )
                    )
                    res.tool_calls_total += 1
                    if cat == "setu":
                        res.setu_calls += 1
                        res.setu_tool_seen_in_trace = True
                    elif cat == "grep":
                        res.grep_or_rg_calls += 1
                    elif cat == "file_read":
                        res.file_read_calls += 1
                        if fp and fp not in unique_files_set:
                            unique_files_set.add(fp)
                            unique_files.append(fp)
                    else:
                        res.other_calls += 1

            # Track turns conservatively from DONE agent_response steps if result omits num_turns.
            if step_type == "agent_response" and state == "DONE":
                res.num_turns += 1

        elif evt_type == "result":
            result_obj = evt.get("result") or {}
            res.status = str(result_obj.get("status") or "SUCCESS")
            if isinstance(result_obj.get("response"), str):
                final_response = result_obj["response"]
            if isinstance(result_obj.get("duration_seconds"), (int, float)):
                res.duration_seconds = float(result_obj["duration_seconds"])
            if isinstance(result_obj.get("num_turns"), int):
                res.num_turns = result_obj["num_turns"]
            cid = result_obj.get("conversation_id") or ""
            if cid:
                res.conversation_id = str(cid)

            usage = result_obj.get("usage") or {}
            if isinstance(usage, dict):
                res.input_tokens = int(usage.get("input_tokens") or 0)
                res.output_tokens = int(usage.get("output_tokens") or 0)
                res.thinking_tokens = int(usage.get("thinking_tokens") or 0)
                res.cache_read_tokens = int(usage.get("cache_read_tokens") or 0)
                res.total_tokens = int(
                    usage.get("total_tokens")
                    or (res.input_tokens + res.output_tokens)
                )

    res.unique_files_list = unique_files
    res.unique_files_read = len(unique_files)
    return final_response if final_response else "".join(response_chunks)


def _parse_opencode_stream(
    stdout_text: str,
    repo_root: Path,
    res: ArmResult,
) -> str:
    """Parse `opencode run --format json` NDJSON output into `res`."""
    response_chunks: list[str] = []
    unique_files: list[str] = []
    unique_files_set: set[str] = set()

    for line in stdout_text.splitlines():
        line = line.strip()
        if not line or not line.startswith("{"):
            continue
        try:
            evt = json.loads(line)
        except json.JSONDecodeError:
            continue

        evt_type = str(evt.get("type") or "").lower()
        part = evt.get("part") if isinstance(evt.get("part"), dict) else {}

        if evt_type == "text":
            txt = part.get("text") or evt.get("text") or ""
            if isinstance(txt, str):
                response_chunks.append(txt)
        elif evt_type == "tool_use":
            tool_name = str(part.get("tool") or evt.get("tool") or "")
            state = part.get("state") if isinstance(part.get("state"), dict) else {}
            args = state.get("input") or part.get("input") or {}
            args = _parse_json_if_str(args)
            if not isinstance(args, dict):
                args = {}
            if tool_name:
                display, cat, target, fp = _classify_tool_call(tool_name, args, repo_root)
                res.trace.append(
                    TraceEntry(
                        step=len(res.trace) + 1,
                        tool=display,
                        category=cat,
                        target=target,
                    )
                )
                res.tool_calls_total += 1
                if cat == "setu":
                    res.setu_calls += 1
                    res.setu_tool_seen_in_trace = True
                elif cat == "grep":
                    res.grep_or_rg_calls += 1
                elif cat == "file_read":
                    res.file_read_calls += 1
                    if fp and fp not in unique_files_set:
                        unique_files_set.add(fp)
                        unique_files.append(fp)
                else:
                    res.other_calls += 1
        elif evt_type in ("step_finish", "result"):
            res.num_turns += 1
            tokens = part.get("tokens") or evt.get("tokens") or {}
            if isinstance(tokens, dict):
                inp = int(tokens.get("input") or 0)
                out = int(tokens.get("output") or 0)
                reasoning = int(tokens.get("reasoning") or 0)
                cache_obj = tokens.get("cache") if isinstance(tokens.get("cache"), dict) else {}
                cache_read = int(cache_obj.get("read") or 0)
                res.input_tokens += inp
                res.output_tokens += out
                res.thinking_tokens += reasoning
                res.cache_read_tokens += cache_read
                res.total_tokens += inp + out

    res.status = "SUCCESS"
    res.unique_files_list = unique_files
    res.unique_files_read = len(unique_files)
    return "".join(response_chunks)


def _run_arm(
    *,
    harness: str,
    arm: str,
    enable_setu: bool,
    task: dict[str, Any],
    repo_path: Path,
    binary_path: Path,
    model: str | None,
    print_timeout: int,
) -> ArmResult:
    res = ArmResult(
        arm=arm,
        task_id=task["id"],
        repo_id=task["repo_id"],
        status="ERROR",
        accuracy="FAIL",
        setu_mcp_configured=enable_setu,
    )

    tmp_cache = Path(tempfile.mkdtemp(prefix=f"setu_tier2_cache_{task['id']}_"))
    try:
        with _isolate_mcp_config(harness, repo_path, enable_setu, binary_path, tmp_cache):
            if harness == "agy":
                cmd = [
                    "agy",
                    "-p",
                    task["prompt"],
                    "--output-format",
                    "stream-json",
                    "--dangerously-skip-permissions",
                    "--no-server",
                    "--print-timeout",
                    f"{print_timeout}s",
                ]
                if model:
                    cmd.extend(["--model", model])
            else:
                cmd = [
                    "opencode",
                    "run",
                    "--format",
                    "json",
                    "--auto",
                ]
                if model:
                    cmd.extend(["--model", model])
                cmd.append(task["prompt"])

            t0 = time.monotonic()
            try:
                proc = subprocess.run(
                    cmd,
                    cwd=str(repo_path),
                    capture_output=True,
                    text=True,
                    timeout=print_timeout + 30,
                    check=False,
                )
            except subprocess.TimeoutExpired:
                res.status = "TIMEOUT"
                res.error = f"exceeded {print_timeout + 30}s wall-clock timeout"
                res.duration_seconds = round(time.monotonic() - t0, 2)
                return res

            wall = time.monotonic() - t0
            if harness == "agy":
                response_text = _parse_agy_stream(proc.stdout, repo_path, res)
            else:
                response_text = _parse_opencode_stream(proc.stdout, repo_path, res)

            if res.duration_seconds <= 0.0:
                res.duration_seconds = round(wall, 2)
            else:
                res.duration_seconds = round(res.duration_seconds, 2)

            if proc.returncode != 0 and res.status != "SUCCESS":
                res.status = f"EXIT_{proc.returncode}"
                res.error = _compact_str(proc.stderr or proc.stdout, 300)

            res.response_preview = _compact_str(response_text, 400)
            acc, matched, missing = _score_accuracy(response_text, task)
            res.accuracy = acc
            res.matched_checks = matched
            res.missing_checks = missing
            return res
    finally:
        shutil.rmtree(tmp_cache, ignore_errors=True)


def _fmt_delta(a: int, b: int) -> str:
    if a <= 0:
        return "n/a"
    pct = ((b - a) / a) * 100.0
    sign = "+" if pct > 0 else ""
    return f"{sign}{pct:.1f}%"


def _render_trace_column(trace: list[TraceEntry], max_rows: int = 20) -> list[str]:
    if not trace:
        return ["(no tool calls)"]
    lines = [f"{t.step}. `{t.tool}` ({t.target})" if t.target else f"{t.step}. `{t.tool}`" for t in trace[:max_rows]]
    if len(trace) > max_rows:
        lines.append(f"... (+{len(trace) - max_rows} more)")
    return lines


def _build_observations(results: list[TaskResult]) -> list[str]:
    obs: list[str] = []
    for tr in results:
        a, b = tr.arm_a, tr.arm_b
        if b.setu_calls == 0:
            obs.append(
                f"- **{tr.task_id}**: Model ignored all Setu tools in Arm B (`setu_calls=0`) "
                f"despite Setu MCP being configured."
            )
        if a.total_tokens > 0 and b.total_tokens > a.total_tokens:
            delta = _fmt_delta(a.total_tokens, b.total_tokens)
            obs.append(
                f"- **{tr.task_id}**: Arm B used MORE tokens than Arm A ({b.total_tokens:,} vs "
                f"{a.total_tokens:,}, {delta}); MCP schema overhead or extra turns outweighed savings."
            )
        elif a.total_tokens > 0 and b.total_tokens < a.total_tokens:
            delta = _fmt_delta(a.total_tokens, b.total_tokens)
            obs.append(
                f"- **{tr.task_id}**: Arm B reduced total tokens ({b.total_tokens:,} vs "
                f"{a.total_tokens:,}, {delta}) with {b.setu_calls} Setu call(s)."
            )
        if a.accuracy != b.accuracy:
            obs.append(
                f"- **{tr.task_id}**: Accuracy diverged — Arm A `{a.accuracy}` vs Arm B `{b.accuracy}`."
            )
        elif a.accuracy == "FAIL":
            obs.append(
                f"- **{tr.task_id}**: Both arms missed checks (A missing: {a.missing_checks}; "
                f"B missing: {b.missing_checks})."
            )
    if not obs:
        obs.append("- Both arms performed identically on all measured checks.")
    return obs


def _render_markdown(
    *,
    harness: str,
    model: str | None,
    binary_path: Path,
    timeout: int,
    timestamp: str,
    results: list[TaskResult],
) -> str:
    lines: list[str] = [
        "# Tier 2 Live Agent A/B Benchmark Report",
        "",
        f"- Harness: `{harness}`",
        f"- Model: `{model or 'cli-default'}`",
        f"- Binary: `{binary_path}`",
        f"- Per-arm timeout: `{timeout}s`",
        f"- Timestamp (UTC): `{timestamp}`",
        "",
        "## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)",
        "",
        "| Task | Arm | Acc | Total Tokens | Token Delta | Input | Output | Thinking | Cache Read | Turns | Tools | Files Read | Setu Calls | Duration (s) |",
        "| --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]

    tot_a_tok = tot_b_tok = 0
    tot_a_turns = tot_b_turns = 0
    tot_a_files = tot_b_files = 0
    tot_a_tools = tot_b_tools = 0
    tot_b_setu = 0
    tot_a_dur = tot_b_dur = 0.0
    pass_a = pass_b = 0

    for tr in results:
        a, b = tr.arm_a, tr.arm_b
        delta = _fmt_delta(a.total_tokens, b.total_tokens)
        lines.append(
            f"| `{tr.task_id}` | A (Base) | {a.accuracy} | {a.total_tokens:,} | - | "
            f"{a.input_tokens:,} | {a.output_tokens:,} | {a.thinking_tokens:,} | "
            f"{a.cache_read_tokens:,} | {a.num_turns} | {a.tool_calls_total} | "
            f"{a.unique_files_read} | {a.setu_calls} | {a.duration_seconds:.2f} |"
        )
        lines.append(
            f"| `{tr.task_id}` | B (+Setu) | {b.accuracy} | {b.total_tokens:,} | {delta} | "
            f"{b.input_tokens:,} | {b.output_tokens:,} | {b.thinking_tokens:,} | "
            f"{b.cache_read_tokens:,} | {b.num_turns} | {b.tool_calls_total} | "
            f"{b.unique_files_read} | {b.setu_calls} | {b.duration_seconds:.2f} |"
        )
        tot_a_tok += a.total_tokens
        tot_b_tok += b.total_tokens
        tot_a_turns += a.num_turns
        tot_b_turns += b.num_turns
        tot_a_files += a.unique_files_read
        tot_b_files += b.unique_files_read
        tot_a_tools += a.tool_calls_total
        tot_b_tools += b.tool_calls_total
        tot_b_setu += b.setu_calls
        tot_a_dur += a.duration_seconds
        tot_b_dur += b.duration_seconds
        if a.accuracy == "PASS":
            pass_a += 1
        if b.accuracy == "PASS":
            pass_b += 1

    n = len(results)
    lines.append(
        f"| **TOTAL** | A (Base) | {pass_a}/{n} | **{tot_a_tok:,}** | - | - | - | - | - | "
        f"{tot_a_turns} | {tot_a_tools} | {tot_a_files} | 0 | {tot_a_dur:.2f} |"
    )
    lines.append(
        f"| **TOTAL** | B (+Setu) | {pass_b}/{n} | **{tot_b_tok:,}** | **{_fmt_delta(tot_a_tok, tot_b_tok)}** | "
        f"- | - | - | - | {tot_b_turns} | {tot_b_tools} | {tot_b_files} | {tot_b_setu} | {tot_b_dur:.2f} |"
    )

    lines.extend([
        "",
        "## Side-by-Side Tool Traces",
        "",
    ])

    for tr in results:
        lines.append(f"### `{tr.task_id}` (`{tr.repo_id}`)")
        lines.append("")
        lines.append("| Step | Arm A (Baseline) | Arm B (+ Setu) |")
        lines.append("| ---: | --- | --- |")
        col_a = _render_trace_column(tr.arm_a.trace)
        col_b = _render_trace_column(tr.arm_b.trace)
        rows = max(len(col_a), len(col_b))
        for i in range(rows):
            ca = col_a[i].replace("|", "\\|") if i < len(col_a) else ""
            cb = col_b[i].replace("|", "\\|") if i < len(col_b) else ""
            lines.append(f"| {i + 1} | {ca} | {cb} |")
        lines.append("")

    lines.extend([
        "## Honest Observations",
        "",
        *_build_observations(results),
        "",
    ])
    return "\n".join(lines)


def _print_console_summary(results: list[TaskResult]) -> None:
    print("\n=== Tier 2 Live A/B Summary ===")
    for tr in results:
        a, b = tr.arm_a, tr.arm_b
        print(
            f"  {tr.task_id}: "
            f"A[{a.accuracy} {a.total_tokens:,} tok, {a.num_turns}t, {a.tool_calls_total} calls, {a.duration_seconds:.1f}s] vs "
            f"B[{b.accuracy} {b.total_tokens:,} tok ({_fmt_delta(a.total_tokens, b.total_tokens)}), "
            f"{b.num_turns}t, {b.tool_calls_total} calls ({b.setu_calls} setu), {b.duration_seconds:.1f}s]"
        )


def main() -> int:
    parser = argparse.ArgumentParser(description="Tier 2 live agent A/B harness for Setu MCP")
    parser.add_argument("--harness", choices=["agy", "opencode"], default="agy")
    parser.add_argument("--tasks", default="all", help="'all' or comma-separated task IDs")
    parser.add_argument("--model", default=None, help="Optional model slug passed to harness CLI")
    parser.add_argument("--binary", default="./target/release/setu", help="Path to setu binary")
    parser.add_argument("--out-dir", default="bench/results", help="Directory for output artifacts")
    parser.add_argument("--print-timeout", type=int, default=180, help="Per-arm timeout in seconds")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    binary_path = Path(args.binary)
    if not binary_path.is_absolute():
        binary_path = (repo_root / binary_path).resolve()
    if not binary_path.is_file():
        print(f"error: setu binary not found at {binary_path}", file=sys.stderr)
        return 1

    repos_data = json.loads((repo_root / "bench" / "repos.json").read_text(encoding="utf-8"))
    repo_map = {r["id"]: (repo_root / r["path"]).resolve() for r in repos_data["repos"]}

    tasks_data = json.loads((repo_root / "bench" / "tier2_tasks.json").read_text(encoding="utf-8"))
    all_tasks: list[dict[str, Any]] = tasks_data["tasks"]

    if args.tasks.strip().lower() == "all":
        selected_tasks = all_tasks
    else:
        wanted = {t.strip() for t in args.tasks.split(",") if t.strip()}
        selected_tasks = [t for t in all_tasks if t["id"] in wanted]
        if not selected_tasks:
            print(f"error: no matching tasks for --tasks {args.tasks}", file=sys.stderr)
            return 1

    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = (repo_root / out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    results: list[TaskResult] = []
    for task in selected_tasks:
        repo_path = repo_map.get(task["repo_id"])
        if repo_path is None or not repo_path.is_dir():
            print(f"error: repo '{task['repo_id']}' not found at {repo_path}", file=sys.stderr)
            return 1

        print(f"\n[{task['id']}] Running Arm A (Baseline) on {task['repo_id']}...", flush=True)
        arm_a = _run_arm(
            harness=args.harness,
            arm="A",
            enable_setu=False,
            task=task,
            repo_path=repo_path,
            binary_path=binary_path,
            model=args.model,
            print_timeout=args.print_timeout,
        )
        print(
            f"  -> Arm A: status={arm_a.status} acc={arm_a.accuracy} tokens={arm_a.total_tokens:,} "
            f"turns={arm_a.num_turns} tools={arm_a.tool_calls_total} setu={arm_a.setu_calls} "
            f"dur={arm_a.duration_seconds:.2f}s",
            flush=True,
        )

        print(f"[{task['id']}] Running Arm B (+ Setu) on {task['repo_id']}...", flush=True)
        arm_b = _run_arm(
            harness=args.harness,
            arm="B",
            enable_setu=True,
            task=task,
            repo_path=repo_path,
            binary_path=binary_path,
            model=args.model,
            print_timeout=args.print_timeout,
        )
        print(
            f"  -> Arm B: status={arm_b.status} acc={arm_b.accuracy} tokens={arm_b.total_tokens:,} "
            f"turns={arm_b.num_turns} tools={arm_b.tool_calls_total} setu={arm_b.setu_calls} "
            f"dur={arm_b.duration_seconds:.2f}s",
            flush=True,
        )

        results.append(
            TaskResult(
                task_id=task["id"],
                category=task["category"],
                repo_id=task["repo_id"],
                arm_a=arm_a,
                arm_b=arm_b,
            )
        )

    timestamp = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    json_payload = {
        "suite": tasks_data.get("suite", "tier2_live_ab"),
        "harness": args.harness,
        "model": args.model or "cli-default",
        "binary": str(binary_path),
        "print_timeout_seconds": args.print_timeout,
        "timestamp_utc": timestamp,
        "results": [asdict(r) for r in results],
    }

    json_path = out_dir / "tier2_latest.json"
    md_path = out_dir / "tier2_latest.md"
    json_path.write_text(json.dumps(json_payload, indent=2) + "\n", encoding="utf-8")
    md_path.write_text(
        _render_markdown(
            harness=args.harness,
            model=args.model,
            binary_path=binary_path,
            timeout=args.print_timeout,
            timestamp=timestamp,
            results=results,
        ),
        encoding="utf-8",
    )

    _print_console_summary(results)
    print(f"\nWrote:\n  - {json_path}\n  - {md_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
