# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `180s`
- Timestamp (UTC): `2026-12-25T07:55:39Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 10.01 | 2.05 | 9.25 |
| `excalidraw` | 9.40 | 10.83 | 9.56 |
| `setu` | 9.60 | 0.28 | 8.85 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_anchor` | A (Base) | PASS | 23029 | - | 3 | 0 | 19.84 | 10.44 | 1 | 1 | 22497 | 532 | 231 | 37542 |
| `excalidraw_ui_anchor` | B (+Setu) | PASS | 22451 | -2.5% | 3 | 1 | 18.31 | 8.75 | 1 | 2 | 21837 | 614 | 324 | 40638 |
| `caddy_nl_architecture` | A (Base) | PASS | 23067 | - | 2 | 0 | 18.40 | 8.39 | 1 | 1 | 22632 | 435 | 165 | 28771 |
| `caddy_nl_architecture` | B (+Setu) | PASS | 29595 | +28.3% | 3 | 0 | 16.85 | 7.60 | 1 | 2 | 28656 | 939 | 710 | 41040 |
| `setu_blast_radius` | A (Base) | PASS | 29347 | - | 10 | 0 | 28.63 | 19.03 | 1 | 5 | 27901 | 1446 | 640 | 61204 |
| `setu_blast_radius` | B (+Setu) | PASS | 35942 | +22.5% | 17 | 3 | 41.11 | 32.26 | 1 | 8 | 33886 | 2056 | 882 | 97738 |
| **TOTAL** | A (Base) | 3/3 | **75443** | - | 15 | 0 | 66.87 | 37.86 | 3 | 7 | - | - | - | - |
| **TOTAL** | B (+Setu) | 3/3 | **87988** | **+16.6%** | 23 | 4 | 76.27 | 48.61 | 3 | 12 | - | - | - | - |

## Side-by-Side Tool Traces

### `excalidraw_ui_anchor` (`excalidraw`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "labels\.colorPicker" --glob '*.tsx' --glob '*.ts') | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 2 | 2. `run_command` (git grep -n "labels\.colorPicker" -- "*.tsx" "*.ts") | 2. `setu:search_anchored` (labels.colorPicker) |
| 3 | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |

### `caddy_nl_architecture` (`caddy`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -n "func (h \*Handler) ServeHTTP" modules/caddyhttp/reverseproxy/reverseproxy.go) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 2 | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |
| 3 |  | 3. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `setu_blast_radius` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "hash_content") | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` (git grep -n "hash_content") | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_anchored.json) |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search_symbols.json) |
| 4 | 4. `read_file` (src/lsp/pool.rs) | 4. `setu:search_symbols` (hash_content) |
| 5 | 5. `read_file` (src/search/mod.rs) | 5. `setu:inspect_symbol` (hash_content) |
| 6 | 6. `read_file` (src/store/turbo.rs) | 6. `setu:inspect_symbol` (symbol_id=602) |
| 7 | 7. `read_file` (src/workspace.rs) | 7. `run_command` (rg -n hash_content src/) |
| 8 | 8. `read_file` (src/workspace.rs) | 8. `run_command` (git grep -n hash_content) |
| 9 | 9. `read_file` (src/store/turbo.rs) | 9. `read_file` (src/daemon/paths.rs) |
| 10 | 10. `read_file` (src/store/turbo.rs) | 10. `read_file` (src/lsp/pool.rs) |
| 11 |  | 11. `read_file` (src/search/mod.rs) |
| 12 |  | 12. `read_file` (src/store/turbo.rs) |
| 13 |  | 13. `read_file` (src/store/turbo.rs) |
| 14 |  | 14. `read_file` (src/workspace.rs) |
| 15 |  | 15. `read_file` (src/daemon/paths.rs) |
| 16 |  | 16. `read_file` (src/workspace.rs) |
| 17 |  | 17. `read_file` (src/store/turbo.rs) |

## Honest Observations

- **excalidraw_ui_anchor**: Arm B reduced total tokens (22451 vs 23029, -2.5%) with 1 Setu call(s).
- **caddy_nl_architecture**: Model made zero Setu calls in Arm B (`setu_calls=0`) despite MCP config and `AGENTS.md` routing rule.
- **caddy_nl_architecture**: Arm B used MORE tokens than Arm A (29595 vs 23067, +28.3%); MCP schema/routing overhead or extra turns outweighed savings.
- **setu_blast_radius**: Arm B used MORE tokens than Arm A (35942 vs 29347, +22.5%); MCP schema/routing overhead or extra turns outweighed savings.
