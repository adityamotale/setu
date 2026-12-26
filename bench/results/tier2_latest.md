# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `240s`
- Timestamp (UTC): `2026-12-26T09:26:32Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 8.55 | 2.17 | 8.60 |
| `excalidraw` | 10.41 | 10.20 | 9.20 |
| `fastapi` | 9.10 | 10.62 | 9.10 |
| `jq` | 9.07 | 0.31 | 10.17 |
| `ripgrep` | 9.35 | 1.43 | 8.37 |
| `setu` | 9.57 | 0.25 | 11.53 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_to_handler` | `ui_to_handler` | A (Base) | PASS | 24935 | - | 4 | 0 | 27.01 | 16.60 | 1 | 1 | 24232 | 703 | 239 | 53396 |
| `excalidraw_ui_to_handler` | `ui_to_handler` | B (+Setu) | PASS | 26484 | +6.2% | 4 | 2 | 21.18 | 11.98 | 1 | 2 | 25384 | 1100 | 675 | 56581 |
| `fastapi_error_flow` | `error_flow` | A (Base) | PASS | 27015 | - | 5 | 0 | 28.35 | 19.25 | 1 | 1 | 26120 | 895 | 347 | 62411 |
| `fastapi_error_flow` | `error_flow` | B (+Setu) | PASS | 23146 | -14.3% | 4 | 2 | 30.20 | 21.10 | 1 | 2 | 22305 | 841 | 399 | 38443 |
| `caddy_subsystem_map` | `cold_onboarding` | A (Base) | PASS | 22429 | - | 2 | 0 | 21.36 | 12.81 | 1 | 1 | 21486 | 943 | 416 | 28997 |
| `caddy_subsystem_map` | `cold_onboarding` | B (+Setu) | PASS | 26717 | +19.1% | 3 | 1 | 19.11 | 10.51 | 1 | 2 | 25609 | 1108 | 587 | 49845 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | A (Base) | PASS | 32220 | - | 4 | 0 | 17.34 | 7.99 | 1 | 2 | 31421 | 799 | 309 | 12639 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | B (+Setu) | PASS | 27599 | -14.3% | 4 | 2 | 26.71 | 18.34 | 1 | 2 | 25735 | 1864 | 1290 | 54352 |
| `jq_c_error_and_build` | `c_and_build` | A (Base) | PASS | 22627 | - | 4 | 0 | 24.95 | 15.88 | 1 | 2 | 21786 | 841 | 424 | 36587 |
| `jq_c_error_and_build` | `c_and_build` | B (+Setu) | PASS | 23916 | +5.7% | 5 | 3 | 22.24 | 12.07 | 1 | 2 | 22592 | 1324 | 857 | 39312 |
| `setu_refactor_impact` | `blast_radius` | A (Base) | PASS | 32708 | - | 14 | 0 | 31.13 | 21.56 | 1 | 6 | 30574 | 2134 | 946 | 81215 |
| `setu_refactor_impact` | `blast_radius` | B (+Setu) | PASS | 23475 | -28.2% | 4 | 2 | 32.46 | 20.93 | 1 | 2 | 21015 | 2460 | 1676 | 29082 |
| **TOTAL** | all | A (Base) | 6/6 | **161934** | - | 33 | 0 | 150.14 | 94.09 | 6 | 13 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 6/6 | **151337** | **-6.5%** | 24 | 12 | 151.90 | 94.93 | 6 | 12 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_to_handler` (`excalidraw` · `ui_to_handler`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker" --glob "*.tsx" --glob "*.ts") | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker" -- "*.tsx" "*.ts") | 2. `setu:search` (labels.colorPicker) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |
| 4 | 4. `run_command` (git grep -n "colorPickerKeyNavHandler" -- packages/excalidraw/components/ColorPicker/ke...) | 4. `setu:search` (colorPickerKeyNavHandler) |

### `fastapi_error_flow` (`fastapi` · `error_flow`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "Response not awaited" fastapi/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -rn "Response not awaited" fastapi/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (fastapi/routing.py) | 3. `setu:search` (Response not awaited.) |
| 4 | 4. `run_command` (grep -rn "request_response(" fastapi/) | 4. `setu:inspect_symbol` (request_response (fastapi/routing.py)) |
| 5 | 5. `run_command` (grep -rn "\brequest_response\b" fastapi/) |  |

### `caddy_subsystem_map` (`caddy` · `cold_onboarding`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -n -E '^(func init\|func \(.*\) (CaddyModule\|Provision\|Cleanup\|ServeHTTP)\(\|type Ha...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 2. `setu:search` (include_tests=false, limit=8) |
| 3 |  | 3. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `ripgrep_multicrate_flow` (`ripgrep` · `multicrate_trace`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "max_count" crates/core crates/searcher) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -rn "fn max_matches" crates/searcher) | 2. `setu:search` (include_code=true, include_tests=false) |
| 3 | 3. `read_file` (crates/core/flags/defs.rs) | 3. `setu:search` (include_code=true, include_tests=false) |
| 4 | 4. `read_file` (crates/core/flags/hiargs.rs) | 4. `read_file` (crates/core/flags/hiargs.rs) |

### `jq_c_error_and_build` (`jq` · `c_and_build`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "Out of bounds negative array index" src/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` (src/jv.c) | 2. `setu:search` (Out of bounds negative array index) |
| 3 | 3. `run_command` (grep -rn "jv_invalid_with_msg" src/jv.h && grep -rn "src/jv.c" Makefile.am) | 3. `setu:search` (queries=["jv_invalid_with_msg","src/jv.c"], scope=config_env) |
| 4 | 4. `read_file` (Makefile.am) | 4. `setu:search` (jv_invalid_with_msg) |
| 5 |  | 5. `read_file` (Makefile.am) |

### `setu_refactor_impact` (`setu` · `blast_radius`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n '\bhash_content\b' --hidden --glob '!.git' --glob '!target' --glob '!bench_repos') | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n -w hash_content) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `setu:inspect_symbol` (hash_content) |
| 4 | 4. `read_file` (src/io/reader.rs) | 4. `setu:search` (hash_content) |
| 5 | 5. `read_file` (src/lsp/pool.rs) |  |
| 6 | 6. `read_file` (src/search/mod.rs) |  |
| 7 | 7. `read_file` (src/store/turbo.rs) |  |
| 8 | 8. `read_file` (src/store/turbo.rs) |  |
| 9 | 9. `read_file` (src/store/turbo.rs) |  |
| 10 | 10. `read_file` (src/workspace.rs) |  |
| 11 | 11. `read_file` (src/daemon/paths.rs) |  |
| 12 | 12. `read_file` (src/store/turbo.rs) |  |
| 13 | 13. `read_file` (src/workspace.rs) |  |
| 14 | 14. `run_command` (sed -n '1470,1680p' src/store/turbo.rs \| grep -n 'fn ') |  |

## Honest Observations

- **excalidraw_ui_to_handler**: Arm B used MORE tokens than Arm A (26484 vs 24935, +6.2%); MCP schema/routing overhead or extra turns outweighed savings.
- **fastapi_error_flow**: Arm B reduced total tokens (23146 vs 27015, -14.3%) with 2 Setu call(s).
- **caddy_subsystem_map**: Arm B used MORE tokens than Arm A (26717 vs 22429, +19.1%); MCP schema/routing overhead or extra turns outweighed savings.
- **ripgrep_multicrate_flow**: Arm B reduced total tokens (27599 vs 32220, -14.3%) with 2 Setu call(s).
- **jq_c_error_and_build**: Arm B used MORE tokens than Arm A (23916 vs 22627, +5.7%); MCP schema/routing overhead or extra turns outweighed savings.
- **setu_refactor_impact**: Arm B reduced total tokens (23475 vs 32708, -28.2%) with 2 Setu call(s).
