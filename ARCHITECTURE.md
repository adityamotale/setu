# Setu Architecture

## Purpose

Setu is a fast, local Rust code-intelligence MCP server bridging codebases and
AI coding harnesses. It maintains an incremental AST-backed index, lexical and
structural search, and lazy LSP enrichment behind a minimal tool surface.

## Setu v0.1.0 MCP Tool Surface

Setu exposes 4 MCP tools:

1. `get_repo_map(path?, focus?)` — centrality-ranked AST skeleton tailored to
   repo type.
2. `search_symbols(query, kind?, path?)` — tiered F1 search (exact -> prefix ->
   trigram -> BM25F + centrality + test penalty).
3. `search_anchored(query, scope?)` — AST-scoped search for `ui_text`, `i18n`,
   `route`, `config_env`, `error_msg`, and `docs` returning the owning symbol,
   component, or HTML section.
4. `inspect_symbol(symbol_id, depth=1)` — F2 lazy LSP + cached call/type graph
   with hard fan-out caps.

## Process Model

A single Rust binary serves both roles:

- **MCP Shim:** Lightweight `stdio` frontend with a `< 50 ms` handshake that
  forwards JSON-RPC requests to the daemon.
- **Background Daemon:** Auto-managed local process holding the warm index,
  performing incremental file sync, and running a lazy LSP pool with idle RAM
  reclaim.

## Hard End-to-End Latency Budgets

| Operation | Budget |
| --- | --- |
| MCP Shim Handshake | `< 50 ms` |
| Hot Query (`search_symbols` / `search_anchored`) | `< 5 ms` p95 |
| Single-File Incremental Re-index | `< 10 ms` |
| Cold Full-Repo AST Index (~2k files) | `< 2 s` |

## Core Invariants

- **Pure binary crate:** `src/main.rs` only (no `src/lib.rs`); cross-module
  items use `pub(crate)` visibility and never bare `pub`.
- **0-based coordinates:** All line numbers in structs and APIs are 0-based
  `u32`.
- **`stderr`-only logging:** `stdout` is strictly reserved for MCP JSON-RPC;
  all diagnostics go to `stderr`.
- **Zero panics in runtime paths:** No `.unwrap()` or `.expect()` outside
  tests.
