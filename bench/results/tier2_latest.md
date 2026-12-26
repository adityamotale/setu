# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `240s`
- Timestamp (UTC): `2026-12-26T08:24:23Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 7.68 | 1.72 | 8.74 |
| `excalidraw` | 11.30 | 10.96 | 10.25 |
| `fastapi` | 9.59 | 8.06 | 8.14 |
| `jq` | 8.28 | 0.27 | 9.84 |
| `ripgrep` | 9.59 | 0.93 | 9.59 |
| `setu` | 12.30 | 0.24 | 8.59 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_to_handler` | `ui_to_handler` | A (Base) | PASS | 25024 | - | 4 | 0 | 23.20 | 11.90 | 1 | 1 | 24175 | 849 | 357 | 53396 |
| `excalidraw_ui_to_handler` | `ui_to_handler` | B (+Setu) | PASS | 23954 | -4.3% | 3 | 1 | 16.49 | 6.24 | 1 | 2 | 22985 | 969 | 597 | 43111 |
| `fastapi_error_flow` | `error_flow` | A (Base) | PASS | 26438 | - | 5 | 0 | 33.18 | 23.59 | 1 | 1 | 25725 | 713 | 226 | 61505 |
| `fastapi_error_flow` | `error_flow` | B (+Setu) | PASS | 23509 | -11.1% | 4 | 2 | 31.11 | 22.97 | 1 | 2 | 22577 | 932 | 479 | 38830 |
| `caddy_subsystem_map` | `cold_onboarding` | A (Base) | PASS | 22636 | - | 2 | 0 | 16.38 | 8.70 | 1 | 0 | 21876 | 760 | 241 | 29354 |
| `caddy_subsystem_map` | `cold_onboarding` | B (+Setu) | PASS | 30289 | +33.8% | 8 | 6 | 24.37 | 15.63 | 1 | 2 | 28822 | 1467 | 586 | 54277 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | A (Base) | PASS | 22820 | - | 5 | 0 | 45.52 | 35.93 | 1 | 2 | 21691 | 1129 | 535 | 37515 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | B (+Setu) | FAIL | 26784 | +17.4% | 8 | 6 | 27.74 | 18.15 | 1 | 2 | 25122 | 1662 | 861 | 57757 |
| `jq_c_error_and_build` | `c_and_build` | A (Base) | PASS | 22632 | - | 4 | 0 | 26.40 | 18.12 | 1 | 2 | 21766 | 866 | 448 | 36509 |
| `jq_c_error_and_build` | `c_and_build` | B (+Setu) | FAIL | 27629 | +22.1% | 5 | 2 | 20.52 | 10.68 | 1 | 3 | 26392 | 1237 | 721 | 57428 |
| `setu_refactor_impact` | `blast_radius` | A (Base) | PASS | 35057 | - | 13 | 0 | 35.50 | 23.20 | 1 | 6 | 33144 | 1913 | 752 | 84491 |
| `setu_refactor_impact` | `blast_radius` | B (+Setu) | PASS | 58410 | +66.6% | 16 | 1 | 35.00 | 26.41 | 1 | 7 | 55967 | 2443 | 1353 | 100821 |
| **TOTAL** | all | A (Base) | 6/6 | **154607** | - | 33 | 0 | 180.18 | 121.44 | 6 | 12 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 4/6 | **190575** | **+23.3%** | 44 | 18 | 155.23 | 100.08 | 6 | 18 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_to_handler` (`excalidraw` · `ui_to_handler`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker" --glob "*.tsx" --glob "*.ts") | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker") | 2. `setu:search` (labels.colorPicker) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |
| 4 | 4. `run_command` (git grep -n "colorPickerKeyNavHandler" packages/excalidraw/components/ColorPicker/keybo...) |  |

### `fastapi_error_flow` (`fastapi` · `error_flow`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "Response not awaited\." fastapi/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -rn "Response not awaited\." fastapi/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (fastapi/routing.py) | 3. `setu:search` (Response not awaited.) |
| 4 | 4. `run_command` (grep -rn "request_response(" fastapi/) | 4. `setu:inspect_symbol` (request_response (fastapi/routing.py)) |
| 5 | 5. `run_command` (grep -rn "request_response" fastapi/) |  |

### `caddy_subsystem_map` (`caddy` · `cold_onboarding`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "caddy.RegisterModule" modules/caddyhttp/reverseproxy/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -nE "^(func init\(\)\|type Handler struct\|func \((Handler\|\*Handler\|.* \*?Handler)\...) | 2. `setu:search` (Handler) |
| 3 |  | 3. `setu:search` (CaddyModule) |
| 4 |  | 4. `setu:search` (Provision) |
| 5 |  | 5. `setu:search` (Cleanup) |
| 6 |  | 6. `setu:search` (ServeHTTP) |
| 7 |  | 7. `setu:search` (init) |
| 8 |  | 8. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `ripgrep_multicrate_flow` (`ripgrep` · `multicrate_trace`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "max_count\|max-count" crates/core crates/searcher) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -rnE "max_count\|max-count" crates/core crates/searcher) | 2. `setu:search` (max_count) |
| 3 | 3. `read_file` (crates/core/flags/defs.rs) | 3. `setu:search` (max_count) |
| 4 | 4. `read_file` (crates/core/flags/hiargs.rs) | 4. `setu:search` (MaxCount) |
| 5 | 5. `run_command` (grep -rn "fn max_matches" crates/searcher) | 5. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 6 |  | 6. `setu:search` (max_matches) |
| 7 |  | 7. `setu:inspect_symbol` (symbol_id=3467) |
| 8 |  | 8. `setu:search` (searcher) |

### `jq_c_error_and_build` (`jq` · `c_and_build`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "Out of bounds negative array index" src/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` (src/jv.c) | 2. `setu:search` (Out of bounds negative array index) |
| 3 | 3. `run_command` (grep -rn "jv_invalid_with_msg" src/jv.h && grep -rn "src/jv\.c" Makefile.am) | 3. `setu:search` (jv_invalid_with_msg) |
| 4 | 4. `read_file` (Makefile.am) | 4. `read_file` (Makefile.am) |
| 5 |  | 5. `read_file` (src/jv.h) |

### `setu_refactor_impact` (`setu` · `blast_radius`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n '\bhash_content\b') | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n -w hash_content) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `setu:inspect_symbol` (hash_content) |
| 4 | 4. `read_file` (src/io/reader.rs) | 4. `run_command` (rg -n hash_content) |
| 5 | 5. `read_file` (src/lsp/pool.rs) | 5. `run_command` (git grep -n hash_content) |
| 6 | 6. `read_file` (src/search/mod.rs) | 6. `read_file` (src/daemon/paths.rs) |
| 7 | 7. `read_file` (src/store/turbo.rs) | 7. `read_file` (src/lsp/pool.rs) |
| 8 | 8. `read_file` (src/store/turbo.rs) | 8. `read_file` (src/search/mod.rs) |
| 9 | 9. `read_file` (src/store/turbo.rs) | 9. `read_file` (src/store/turbo.rs) |
| 10 | 10. `read_file` (src/workspace.rs) | 10. `read_file` (src/store/turbo.rs) |
| 11 | 11. `read_file` (src/store/turbo.rs) | 11. `read_file` (src/store/turbo.rs) |
| 12 | 12. `read_file` (src/workspace.rs) | 12. `read_file` (src/workspace.rs) |
| 13 | 13. `read_file` (src/store/turbo.rs) | 13. `read_file` (src/daemon/paths.rs) |
| 14 |  | 14. `read_file` (src/workspace.rs) |
| 15 |  | 15. `read_file` (src/store/turbo.rs) |
| 16 |  | 16. `read_file` (src/store/turbo.rs) |

## Honest Observations

- **excalidraw_ui_to_handler**: Arm B reduced total tokens (23954 vs 25024, -4.3%) with 1 Setu call(s).
- **fastapi_error_flow**: Arm B reduced total tokens (23509 vs 26438, -11.1%) with 2 Setu call(s).
- **caddy_subsystem_map**: Arm B used MORE tokens than Arm A (30289 vs 22636, +33.8%); MCP schema/routing overhead or extra turns outweighed savings.
- **ripgrep_multicrate_flow**: Arm B used MORE tokens than Arm A (26784 vs 22820, +17.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **ripgrep_multicrate_flow**: Accuracy diverged — Arm A `PASS` vs Arm B `FAIL`.
- **jq_c_error_and_build**: Arm B used MORE tokens than Arm A (27629 vs 22632, +22.1%); MCP schema/routing overhead or extra turns outweighed savings.
- **jq_c_error_and_build**: Accuracy diverged — Arm A `PASS` vs Arm B `FAIL`.
- **setu_refactor_impact**: Arm B used MORE tokens than Arm A (58410 vs 35057, +66.6%); MCP schema/routing overhead or extra turns outweighed savings.
