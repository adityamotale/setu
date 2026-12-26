# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `240s`
- Timestamp (UTC): `2026-12-26T09:03:34Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 9.10 | 2.18 | 8.60 |
| `excalidraw` | 10.76 | 10.56 | 10.46 |
| `fastapi` | 9.64 | 8.01 | 9.34 |
| `jq` | 9.05 | 0.25 | 8.54 |
| `ripgrep` | 9.76 | 0.93 | 8.60 |
| `setu` | 8.64 | 0.30 | 9.91 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_to_handler` | `ui_to_handler` | A (Base) | PASS | 24931 | - | 4 | 0 | 27.20 | 16.44 | 1 | 1 | 24191 | 740 | 247 | 53390 |
| `excalidraw_ui_to_handler` | `ui_to_handler` | B (+Setu) | PASS | 27267 | +9.4% | 5 | 2 | 20.47 | 10.01 | 1 | 3 | 26193 | 1074 | 604 | 57055 |
| `fastapi_error_flow` | `error_flow` | A (Base) | PASS | 24828 | - | 4 | 0 | 26.04 | 16.40 | 1 | 1 | 23909 | 919 | 475 | 49097 |
| `fastapi_error_flow` | `error_flow` | B (+Setu) | PASS | 23636 | -4.8% | 4 | 2 | 26.43 | 17.09 | 1 | 2 | 22609 | 1027 | 621 | 38913 |
| `caddy_subsystem_map` | `cold_onboarding` | A (Base) | PASS | 24561 | - | 3 | 0 | 24.82 | 15.72 | 1 | 1 | 23571 | 990 | 386 | 43853 |
| `caddy_subsystem_map` | `cold_onboarding` | B (+Setu) | PASS | 27379 | +11.5% | 3 | 1 | 19.49 | 10.89 | 1 | 2 | 26308 | 1071 | 513 | 50663 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | A (Base) | PASS | 20667 | - | 4 | 0 | 18.23 | 8.47 | 1 | 3 | 19833 | 834 | 299 | 24363 |
| `ripgrep_multicrate_flow` | `multicrate_trace` | B (+Setu) | PASS | 26955 | +30.4% | 4 | 3 | 25.01 | 16.41 | 1 | 1 | 25681 | 1274 | 726 | 54046 |
| `jq_c_error_and_build` | `c_and_build` | A (Base) | PASS | 22476 | - | 4 | 0 | 21.49 | 12.44 | 1 | 2 | 21716 | 760 | 347 | 36510 |
| `jq_c_error_and_build` | `c_and_build` | B (+Setu) | PASS | 34920 | +55.4% | 7 | 2 | 31.79 | 23.25 | 1 | 3 | 31477 | 3443 | 2832 | 84870 |
| `setu_refactor_impact` | `blast_radius` | A (Base) | FAIL | 33327 | - | 13 | 0 | 29.69 | 21.05 | 1 | 6 | 31266 | 2061 | 766 | 82866 |
| `setu_refactor_impact` | `blast_radius` | B (+Setu) | FAIL | 26040 | -21.9% | 6 | 1 | 28.93 | 19.02 | 1 | 5 | 24012 | 2028 | 1200 | 44608 |
| **TOTAL** | all | A (Base) | 5/6 | **150790** | - | 32 | 0 | 147.47 | 90.52 | 6 | 14 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 5/6 | **166197** | **+10.2%** | 29 | 11 | 152.12 | 96.67 | 6 | 16 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_to_handler` (`excalidraw` · `ui_to_handler`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker" packages/ excalidraw-app/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker") | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `setu:search` (labels.colorPicker) |
| 4 | 4. `run_command` (git grep -n "colorPickerKeyNavHandler" packages/excalidraw/components/ColorPicker/keybo...) | 4. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |
| 5 |  | 5. `setu:search` (colorPickerKeyNavHandler) |

### `fastapi_error_flow` (`fastapi` · `error_flow`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "Response not awaited." fastapi/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -rn "Response not awaited." fastapi/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (fastapi/routing.py) | 3. `setu:search` (Response not awaited.) |
| 4 | 4. `run_command` (grep -rn "request_response" fastapi/) | 4. `setu:inspect_symbol` (request_response (fastapi/routing.py)) |

### `caddy_subsystem_map` (`caddy` · `cold_onboarding`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n '^(func (init\|\([^)]+\) (CaddyModule\|Provision\|Cleanup\|ServeHTTP))\b\|type Handler...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `run_command` (grep -nE '^(func (init\|\([^)]+\) (CaddyModule\|Provision\|Cleanup\|ServeHTTP))\b\|type Hand...) | 2. `setu:search` (limit=10, path_prefix=modules/caddyhttp/reverseproxy) |
| 3 | 3. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 3. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `ripgrep_multicrate_flow` (`ripgrep` · `multicrate_trace`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "max_count" crates/core crates/searcher; grep -rn "pub fn max_matches" crates/...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` (crates/core/flags/defs.rs) | 2. `setu:search` (queries=["max-count","max_count","SearcherBuilder max_count","HighArgs max_count"]) |
| 3 | 3. `read_file` (crates/core/flags/hiargs.rs) | 3. `setu:search` (path_prefix=crates/core, queries=["max_matches","MaxCount::update"]) |
| 4 | 4. `read_file` (crates/searcher/src/searcher/mod.rs) | 4. `setu:search` (searcher) |

### `jq_c_error_and_build` (`jq` · `c_and_build`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -rn "Out of bounds negative array index" src/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` (src/jv.c) | 2. `setu:search` (Out of bounds negative array index) |
| 3 | 3. `run_command` (grep -rn "jv_invalid_with_msg" src/*.h && grep -rn "src/jv.c" Makefile.am) | 3. `setu:search` (jv_invalid_with_msg) |
| 4 | 4. `read_file` (Makefile.am) | 4. `read_file` (Makefile.am) |
| 5 |  | 5. `read_file` (src/jv.h) |
| 6 |  | 6. `read_file` (src/jv.h) |
| 7 |  | 7. `read_file` (Makefile.am) |

### `setu_refactor_impact` (`setu` · `blast_radius`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "hash_content" --hidden --glob '!.git' --glob '!target' --glob '!.local' --glob '...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n hash_content) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `setu:inspect_symbol` (hash_content) |
| 4 | 4. `read_file` (src/lsp/pool.rs) | 4. `read_file` (src/search/mod.rs) |
| 5 | 5. `read_file` (src/search/mod.rs) | 5. `read_file` (src/store/turbo.rs) |
| 6 | 6. `read_file` (src/store/turbo.rs) | 6. `read_file` (src/io/reader.rs) |
| 7 | 7. `read_file` (src/store/turbo.rs) |  |
| 8 | 8. `read_file` (src/store/turbo.rs) |  |
| 9 | 9. `read_file` (src/workspace.rs) |  |
| 10 | 10. `read_file` (src/store/turbo.rs) |  |
| 11 | 11. `read_file` (src/workspace.rs) |  |
| 12 | 12. `read_file` (src/workspace.rs) |  |
| 13 | 13. `read_file` (src/io/reader.rs) |  |

## Honest Observations

- **excalidraw_ui_to_handler**: Arm B used MORE tokens than Arm A (27267 vs 24931, +9.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **fastapi_error_flow**: Arm B reduced total tokens (23636 vs 24828, -4.8%) with 2 Setu call(s).
- **caddy_subsystem_map**: Arm B used MORE tokens than Arm A (27379 vs 24561, +11.5%); MCP schema/routing overhead or extra turns outweighed savings.
- **ripgrep_multicrate_flow**: Arm B used MORE tokens than Arm A (26955 vs 20667, +30.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **jq_c_error_and_build**: Arm B used MORE tokens than Arm A (34920 vs 22476, +55.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **setu_refactor_impact**: Arm B reduced total tokens (26040 vs 33327, -21.9%) with 1 Setu call(s).
- **setu_refactor_impact**: Both arms missed checks (A missing: ["242"]; B missing: ["242"]).
