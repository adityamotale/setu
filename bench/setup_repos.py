#!/usr/bin/env python3
"""Shallow-clone and pin OSS benchmark repositories into bench_repos/."""

import argparse
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_PATH = ROOT / "bench" / "repos.json"
REPOS_DIR = ROOT / "bench_repos"


def run_git(args: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", *args],
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        check=False,
    )


def clone_or_checkout(entry: dict, pin: bool) -> tuple[bool, str | None, str]:
    repo_id = entry["id"]
    url = entry.get("url")
    if not url:
        return True, entry.get("commit"), "local repo"

    target = ROOT / entry["path"]
    commit = (entry.get("commit") or "").strip()
    is_pinned = bool(commit and commit.upper() != "HEAD")

    if (target / ".git").is_dir():
        head_res = run_git(["rev-parse", "HEAD"], cwd=target)
        head_sha = head_res.stdout.strip() if head_res.returncode == 0 else ""
        if is_pinned and head_sha == commit:
            return True, head_sha, "already at pinned commit"
        if not is_pinned and head_sha:
            if pin:
                return True, head_sha, "existing clone pinned"
            return True, head_sha, "already cloned"

    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists() and not (target / ".git").is_dir():
        return False, None, f"target exists and is not a git repo: {target}"

    if is_pinned:
        if not target.exists():
            target.mkdir(parents=True, exist_ok=True)
            res = run_git(["init"], cwd=target)
            if res.returncode != 0:
                return False, None, f"git init failed: {res.stderr.strip()}"
            res = run_git(["remote", "add", "origin", url], cwd=target)
            if res.returncode != 0:
                return False, None, f"git remote add failed: {res.stderr.strip()}"
        res = run_git(["fetch", "--depth", "1", "origin", commit], cwd=target)
        if res.returncode != 0:
            return False, None, f"git fetch failed: {res.stderr.strip()}"
        res = run_git(["checkout", "FETCH_HEAD"], cwd=target)
        if res.returncode != 0:
            return False, None, f"git checkout failed: {res.stderr.strip()}"
        return True, commit, "checked out pinned commit"

    res = run_git(["clone", "--depth", "1", url, str(target)])
    if res.returncode != 0:
        return False, None, f"git clone failed: {res.stderr.strip()}"
    head_res = run_git(["rev-parse", "HEAD"], cwd=target)
    if head_res.returncode != 0:
        return False, None, f"git rev-parse HEAD failed: {head_res.stderr.strip()}"
    resolved = head_res.stdout.strip()
    return True, resolved, "shallow-cloned"


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description="Clone/pin Tier 1 benchmark repositories")
    parser.add_argument(
        "--repos",
        default="all",
        help="Comma-separated repo IDs or 'all' (default: all)",
    )
    parser.add_argument(
        "--pin",
        action="store_true",
        help="Write resolved HEAD SHAs back into bench/repos.json",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    repos = manifest["repos"]
    selected = None if args.repos == "all" else {r.strip() for r in args.repos.split(",") if r.strip()}

    targets = [r for r in repos if selected is None or r["id"] in selected]
    if not targets:
        print(f"error: no matching repos for --repos {args.repos}", file=sys.stderr)
        return 2

    failures = 0
    changed = False
    for entry in targets:
        repo_id = entry["id"]
        ok, sha, note = clone_or_checkout(entry, args.pin)
        if ok:
            print(f"[ok] {repo_id}: {note} ({sha or 'n/a'})")
            if args.pin and entry.get("url") and sha and entry.get("commit") != sha:
                entry["commit"] = sha
                changed = True
        else:
            failures += 1
            print(f"[fail] {repo_id}: {note}", file=sys.stderr)

    if changed:
        MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        print(f"updated pinned commits in {MANIFEST_PATH}")

    if failures:
        print(
            f"completed with {failures} failure(s); if outbound network is unavailable, "
            "run `python3 bench/setup_repos.py --pin` in an environment with network access.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
