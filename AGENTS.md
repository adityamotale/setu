# Setu — Agent Execution Rules

You are an execution agent working on **Setu** (a fast, local Rust code-intelligence MCP server).
An external architect designs every task. Your job is strictly to execute the current prompt cleanly and accurately.

## 1. Anti-Bloat & Scope Discipline
- **No unprompted exploration:** Do NOT scan the whole repo, run broad searches, or read unrelated files. Read ONLY the files explicitly named in the task prompt (or files directly imported by them).
- **Strict scope:** Implement ONLY what the prompt asks for. No extra features, no speculative abstractions, no unrequested refactors, and no adding crates unless explicitly approved in the prompt.
- **Ask nothing, guess nothing:** If a prompt requirement is impossible or contradicts existing code, stop and document it under `Blockers` in `.local/report.md` instead of improvising.

## 2. Version & Dependency Policy (Latest Stable Only)
- **No stale or deprecated versions:** NEVER pick outdated crate versions, old Rust editions, or deprecated CI/GitHub Actions versions from memory. Always use actively supported, current stable versions (e.g., Rust `edition = "2024"`).
- **No bleeding-edge or unstable versions:** NEVER use `alpha`, `beta`, `rc`, `nightly`, `dev`, or unverified brand-new breaking releases unless the prompt explicitly asks for them.
- **Verify, don't guess:** Whenever adding a crate approved by the prompt, check its current stable version via `cargo info <crate>` (or use `cargo add` / the exact version specified in the prompt) instead of guessing from training data. For CI/GitHub Actions or external tooling, always use the latest stable major release tag.

## 3. Code & Project Invariants
- **Language:** 100% Rust (stable, `edition = "2024"`). Keep code idiomatic, simple, and low-allocation.
- **MCP stdout rule:** NEVER use `println!` or write logs to `stdout`. All logging/diagnostics MUST go to `stderr`.
- **Coordinates:** All line numbers in structs and APIs are **0-based** (`u32`).
- **Error handling:** No `.unwrap()` or `.expect()` in library/runtime paths (allowed in tests only).

## 4. Verification Before Finishing
Before writing your handoff report, run and ensure all pass:
1. `cargo fmt --check` (run `cargo fmt` if needed)
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`

## 5. Git Commit Standard
- Only commit when the task prompt explicitly instructs you to commit.
- Use **Conventional Commits** (`chore:`, `feat:`, `fix:`, `refactor:`, `test:`, `bench:`) with a concise, imperative 1-line subject (max 72 chars).
- Never commit `.local/`, `target/`, or `bench_repos/`.

## 6. Mandatory Handoff Report (`.local/report.md`)
At the end of EVERY task, overwrite `.local/report.md` using this exact template (keep it concise, max ~40 lines):

```md
# Handoff Report — <Task ID & Name>
- **Status:** DONE | BLOCKED
- **Commit:** <short hash or "not committed">
- **Files Created/Modified:**
  - `path/to/file` — one-line summary
- **Checks:**
  - `cargo fmt --check`: PASS/FAIL
  - `cargo clippy`: PASS/FAIL
  - `cargo test`: PASS/FAIL (<N> passed)
- **Deviations / Blockers:** None (or exact details + error output)
```
