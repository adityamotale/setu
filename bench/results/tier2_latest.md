# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `180s`
- Timestamp (UTC): `2026-12-25T08:45:43Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 11.32 | 3.05 | 10.51 |
| `excalidraw` | 9.65 | 13.62 | 10.06 |
| `setu` | 9.46 | 0.42 | 10.06 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_anchor` | A (Base) | PASS | 22964 | - | 3 | 0 | 27.40 | 17.75 | 1 | 1 | 22458 | 506 | 207 | 37508 |
| `excalidraw_ui_anchor` | B (+Setu) | PASS | 25556 | +11.3% | 4 | 1 | 21.07 | 11.01 | 1 | 2 | 24778 | 778 | 411 | 54213 |
| `caddy_nl_architecture` | A (Base) | PASS | 22955 | - | 2 | 0 | 17.80 | 6.48 | 1 | 1 | 22519 | 436 | 190 | 28808 |
| `caddy_nl_architecture` | B (+Setu) | PASS | 22318 | -2.8% | 2 | 1 | 19.32 | 8.81 | 1 | 1 | 21872 | 446 | 220 | 29881 |
| `setu_blast_radius` | A (Base) | PASS | 47209 | - | 9 | 0 | 31.68 | 22.22 | 1 | 5 | 45913 | 1296 | 527 | 46325 |
| `setu_blast_radius` | B (+Setu) | PASS | 36346 | -23.0% | 12 | 1 | 42.22 | 32.16 | 1 | 6 | 34547 | 1799 | 883 | 98046 |
| **TOTAL** | A (Base) | 3/3 | **93128** | - | 14 | 0 | 76.88 | 46.45 | 3 | 7 | - | - | - | - |
| **TOTAL** | B (+Setu) | 3/3 | **84220** | **-9.6%** | 18 | 3 | 82.61 | 51.98 | 3 | 9 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_anchor` (`excalidraw`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker") | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker") | 2. `setu:search_anchored` (labels.colorPicker) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |
| 4 |  | 4. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |

### `caddy_nl_architecture` (`caddy`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -n "func .* ServeHTTP" modules/caddyhttp/reverseproxy/reverseproxy.go) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 2 | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 2. `setu:search_symbols` (ServeHTTP) |

### `setu_blast_radius` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n hash_content src tests) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n hash_content) | 2. `setu:inspect_symbol` (hash_content) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `run_command` (rg -n hash_content src/) |
| 4 | 4. `read_file` (src/lsp/pool.rs) | 4. `run_command` (git grep -n hash_content) |
| 5 | 5. `read_file` (src/search/mod.rs) | 5. `read_file` (src/daemon/paths.rs) |
| 6 | 6. `read_file` (src/store/turbo.rs) | 6. `read_file` (src/lsp/pool.rs) |
| 7 | 7. `read_file` (src/store/turbo.rs) | 7. `read_file` (src/search/mod.rs) |
| 8 | 8. `read_file` (src/workspace.rs) | 8. `read_file` (src/store/turbo.rs) |
| 9 | 9. `read_file` (src/workspace.rs) | 9. `read_file` (src/store/turbo.rs) |
| 10 |  | 10. `read_file` (src/workspace.rs) |
| 11 |  | 11. `read_file` (src/daemon/paths.rs) |
| 12 |  | 12. `read_file` (src/workspace.rs) |

## Honest Observations

- **excalidraw_ui_anchor**: Arm B used MORE tokens than Arm A (25556 vs 22964, +11.3%); MCP schema/routing overhead or extra turns outweighed savings.
- **caddy_nl_architecture**: Arm B reduced total tokens (22318 vs 22955, -2.8%) with 1 Setu call(s).
- **setu_blast_radius**: Arm B reduced total tokens (36346 vs 47209, -23.0%) with 1 Setu call(s).
