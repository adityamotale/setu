# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `240s`
- Timestamp (UTC): `2026-12-25T09:21:03Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 10.66 | 3.21 | 10.80 |
| `excalidraw` | 11.50 | 12.98 | 10.58 |
| `fastapi` | 11.15 | 16.15 | 10.76 |
| `jq` | 10.59 | 0.65 | 11.35 |
| `ripgrep` | 9.10 | 1.40 | 8.74 |
| `setu` | 9.29 | 0.50 | 9.19 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_to_handler` | `ui_to_handler` | A (Base) | PASS | 27757 | - | 5 | 0 | 34.20 | 22.70 | 1 | 2 | 26706 | 1051 | 546 | 73129 |
| `excalidraw_ui_to_handler` | `ui_to_handler` | B (+Setu) | PASS | 28951 | +4.3% | 6 | 2 | 35.83 | 25.25 | 1 | 4 | 27742 | 1209 | 644 | 74527 |
| `fastapi_error_flow` | `error_flow` | A (Base) | PASS | 24504 | - | 4 | 0 | 31.95 | 20.80 | 1 | 1 | 23818 | 686 | 276 | 48803 |
| `fastapi_error_flow` | `error_flow` | B (+Setu) | PASS | 23349 | -4.7% | 5 | 2 | 38.18 | 27.42 | 1 | 3 | 22454 | 895 | 395 | 38323 |
| `caddy_subsystem_map` | `cold_onboarding` | A (Base) | PASS | 21895 | - | 2 | 0 | 18.90 | 8.24 | 1 | 1 | 21263 | 632 | 182 | 28852 |
| `caddy_subsystem_map` | `cold_onboarding` | B (+Setu) | PASS | 27767 | +26.8% | 6 | 2 | 21.07 | 10.27 | 1 | 4 | 26457 | 1310 | 658 | 48865 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | A (Base) | PASS | 22831 | - | 5 | 0 | 25.82 | 16.72 | 1 | 2 | 21638 | 1193 | 615 | 37524 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | B (+Setu) | PASS | 30063 | +31.7% | 11 | 6 | 27.47 | 18.73 | 1 | 5 | 28449 | 1614 | 736 | 71342 |
| `jq_c_error_and_build` | `c_and_build` | A (Base) | PASS | 22564 | - | 4 | 0 | 29.76 | 19.17 | 1 | 2 | 21812 | 752 | 315 | 36613 |
| `jq_c_error_and_build` | `c_and_build` | B (+Setu) | PASS | 35965 | +59.4% | 10 | 2 | 34.72 | 23.37 | 1 | 6 | 33384 | 2581 | 1878 | 97972 |
| `setu_refactor_impact` | `blast_radius` | A (Base) | PASS | 45381 | - | 12 | 0 | 32.26 | 22.97 | 1 | 6 | 43158 | 2223 | 1022 | 50414 |
| `setu_refactor_impact` | `blast_radius` | B (+Setu) | PASS | 36664 | -19.2% | 15 | 2 | 41.50 | 32.31 | 1 | 7 | 33874 | 2790 | 1450 | 97403 |
| **TOTAL** | all | A (Base) | 6/6 | **164932** | - | 32 | 0 | 172.89 | 110.60 | 6 | 14 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 6/6 | **182759** | **+10.8%** | 53 | 16 | 198.77 | 137.35 | 6 | 29 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_to_handler` (`excalidraw` · `ui_to_handler`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker" --glob "*.tsx" --glob "*.ts") | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker" -- "*.tsx" "*.ts") | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `setu:search_anchored` (labels.colorPicker) |
| 4 | 4. `read_file` (packages/excalidraw/components/ColorPicker/keyboardNavHandlers.ts) | 4. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |
| 5 | 5. `run_command` (git grep -n "export const colorPickerKeyNavHandler\\|export const Picker " -- packages/e...) | 5. `setu:inspect_symbol` (colorPickerKeyNavHandler (packages/excalidraw/components/ColorPicker/keyboardNavHandler...) |
| 6 |  | 6. `read_file` (packages/excalidraw/components/ColorPicker/keyboardNavHandlers.ts) |

### `fastapi_error_flow` (`fastapi` · `error_flow`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "Response not awaited" fastapi/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `run_command` (git grep -n "Response not awaited" fastapi/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (fastapi/routing.py) | 3. `setu:search_anchored` (Response not awaited.) |
| 4 | 4. `run_command` (git grep -n "request_response" fastapi/) | 4. `setu:inspect_symbol` (request_response (fastapi/routing.py)) |
| 5 |  | 5. `read_file` (fastapi/routing.py) |

### `caddy_subsystem_map` (`caddy` · `cold_onboarding`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn -E 'RegisterModule\(\|func \(.*\) (CaddyModule\|Provision\|Cleanup\|ServeHTTP)\(' ...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 3 |  | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 |  | 4. `setu:search_symbols` (Handler) |
| 5 |  | 5. `setu:search_anchored` (http.handlers.reverse_proxy) |
| 6 |  | 6. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `ripgrep_multicrate_flow` (`ripgrep` · `multicrate_trace`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "max_count\|max-count" crates/core crates/searcher) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 2 | 2. `run_command` (grep -rnE "max_count\|max-count" crates/core crates/searcher) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 3 | 3. `read_file` (crates/core/flags/defs.rs) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (crates/core/flags/hiargs.rs) | 4. `setu:search_symbols` (max_count) |
| 5 | 5. `run_command` (grep -rn "fn max_matches" crates/searcher) | 5. `setu:search_symbols` (max_count) |
| 6 |  | 6. `setu:search_anchored` (max-count) |
| 7 |  | 7. `setu:inspect_symbol` (symbol_id=3467) |
| 8 |  | 8. `setu:search_symbols` (HighArgs::searcher) |
| 9 |  | 9. `setu:search_anchored` (max_matches) |
| 10 |  | 10. `read_file` (crates/core/flags/hiargs.rs) |
| 11 |  | 11. `read_file` (crates/core/flags/defs.rs) |

### `jq_c_error_and_build` (`jq` · `c_and_build`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "Out of bounds negative array index" src/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `read_file` (src/jv.c) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 3 | 3. `run_command` (grep -rn "jv_invalid_with_msg" src/*.h && grep -rn "src/jv\.c" Makefile.am) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (Makefile.am) | 4. `setu:search_anchored` (Out of bounds negative array index) |
| 5 |  | 5. `read_file` (src/jv.c) |
| 6 |  | 6. `read_file` (Makefile.am) |
| 7 |  | 7. `setu:search_symbols` (jv_invalid_with_msg) |
| 8 |  | 8. `read_file` (src/jv.h) |
| 9 |  | 9. `run_command` (nl -ba Makefile.am \| sed -n '12,16p') |
| 10 |  | 10. `run_command` (nl -ba src/jv.h \| sed -n '68,72p') |

### `setu_refactor_impact` (`setu` · `blast_radius`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n '\bhash_content\b') | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n -w hash_content) | 2. `setu:inspect_symbol` (hash_content) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 4 | 4. `read_file` (src/io/reader.rs) | 4. `run_command` (rg -n 'hash_content') |
| 5 | 5. `read_file` (src/lsp/pool.rs) | 5. `run_command` (git grep -n hash_content) |
| 6 | 6. `read_file` (src/search/mod.rs) | 6. `setu:inspect_symbol` (hash_content) |
| 7 | 7. `read_file` (src/store/turbo.rs) | 7. `read_file` (src/daemon/paths.rs) |
| 8 | 8. `read_file` (src/store/turbo.rs) | 8. `read_file` (src/lsp/pool.rs) |
| 9 | 9. `read_file` (src/store/turbo.rs) | 9. `read_file` (src/search/mod.rs) |
| 10 | 10. `read_file` (src/workspace.rs) | 10. `read_file` (src/store/turbo.rs) |
| 11 | 11. `read_file` (src/workspace.rs) | 11. `read_file` (src/store/turbo.rs) |
| 12 | 12. `read_file` (src/store/turbo.rs) | 12. `read_file` (src/store/turbo.rs) |
| 13 |  | 13. `read_file` (src/workspace.rs) |
| 14 |  | 14. `read_file` (src/store/turbo.rs) |
| 15 |  | 15. `read_file` (src/workspace.rs) |

## Honest Observations

- **excalidraw_ui_to_handler**: Arm B used MORE tokens than Arm A (28951 vs 27757, +4.3%); MCP schema/routing overhead or extra turns outweighed savings.
- **fastapi_error_flow**: Arm B reduced total tokens (23349 vs 24504, -4.7%) with 2 Setu call(s).
- **caddy_subsystem_map**: Arm B used MORE tokens than Arm A (27767 vs 21895, +26.8%); MCP schema/routing overhead or extra turns outweighed savings.
- **ripgrep_multicrate_flow**: Arm B used MORE tokens than Arm A (30063 vs 22831, +31.7%); MCP schema/routing overhead or extra turns outweighed savings.
- **jq_c_error_and_build**: Arm B used MORE tokens than Arm A (35965 vs 22564, +59.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **setu_refactor_impact**: Arm B reduced total tokens (36664 vs 45381, -19.2%) with 2 Setu call(s).
