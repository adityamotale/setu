# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `180s`
- Timestamp (UTC): `2026-12-25T07:37:45Z`

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | Acc | Total Tokens | Token Delta | Input | Output | Thinking | Cache Read | Turns | Tools | Files Read | Setu Calls | Duration (s) |
| --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `excalidraw_ui_anchor` | A (Base) | PASS | 20,659 | - | 20,300 | 359 | 133 | 24,821 | 1 | 2 | 1 | 0 | 8.12 |
| `excalidraw_ui_anchor` | B (+Setu) | PASS | 23,481 | +13.7% | 22,906 | 575 | 286 | 38,726 | 1 | 3 | 1 | 0 | 25.46 |
| `caddy_nl_architecture` | A (Base) | PASS | 23,033 | - | 22,527 | 506 | 251 | 28,798 | 1 | 2 | 1 | 0 | 10.67 |
| `caddy_nl_architecture` | B (+Setu) | PASS | 23,431 | +1.7% | 22,966 | 465 | 259 | 29,590 | 1 | 2 | 1 | 0 | 8.86 |
| `setu_blast_radius` | A (Base) | PASS | 28,185 | - | 26,781 | 1,404 | 646 | 59,754 | 1 | 10 | 5 | 0 | 22.34 |
| `setu_blast_radius` | B (+Setu) | PASS | 31,604 | +12.1% | 30,168 | 1,436 | 486 | 81,446 | 1 | 12 | 5 | 0 | 30.74 |
| **TOTAL** | A (Base) | 3/3 | **71,877** | - | - | - | - | - | 3 | 14 | 7 | 0 | 41.13 |
| **TOTAL** | B (+Setu) | 3/3 | **78,516** | **+9.2%** | - | - | - | - | 3 | 17 | 7 | 0 | 65.06 |

## Side-by-Side Tool Traces

### `excalidraw_ui_anchor` (`excalidraw`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (git grep -n "labels.colorPicker" -- "*.tsx") | 1. `run_command` (rg -n "labels\.colorPicker") |
| 2 | 2. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) | 2. `run_command` (git grep -n "labels\.colorPicker") |
| 3 |  | 3. `read_file` (packages/excalidraw/components/ColorPicker/Picker.tsx) |

### `caddy_nl_architecture` (`caddy`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (grep -n "func .*ServeHTTP" modules/caddyhttp/reverseproxy/reverseproxy.go) | 1. `run_command` (grep -n "func.*ServeHTTP(" modules/caddyhttp/reverseproxy/reverseproxy.go) |
| 2 | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) | 2. `read_file` (modules/caddyhttp/reverseproxy/reverseproxy.go) |

### `setu_blast_radius` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n hash_content) | 1. `run_command` (rg -n "hash_content" src/) |
| 2 | 2. `run_command` (git grep -n hash_content) | 2. `run_command` (git grep -n "hash_content") |
| 3 | 3. `read_file` (src/daemon/paths.rs) | 3. `read_file` (src/daemon/paths.rs) |
| 4 | 4. `read_file` (src/lsp/pool.rs) | 4. `read_file` (src/lsp/pool.rs) |
| 5 | 5. `read_file` (src/search/mod.rs) | 5. `read_file` (src/search/mod.rs) |
| 6 | 6. `read_file` (src/store/turbo.rs) | 6. `read_file` (src/store/turbo.rs) |
| 7 | 7. `read_file` (src/workspace.rs) | 7. `read_file` (src/workspace.rs) |
| 8 | 8. `read_file` (src/daemon/paths.rs) | 8. `read_file` (src/store/turbo.rs) |
| 9 | 9. `read_file` (src/workspace.rs) | 9. `read_file` (src/daemon/paths.rs) |
| 10 | 10. `run_command` (git grep -n "cfg(test)" src/store/turbo.rs src/search/mod.rs) | 10. `read_file` (src/workspace.rs) |
| 11 |  | 11. `read_file` (src/store/turbo.rs) |
| 12 |  | 12. `read_file` (src/workspace.rs) |

## Honest Observations

- **excalidraw_ui_anchor**: Model ignored all Setu tools in Arm B (`setu_calls=0`) despite Setu MCP being configured.
- **excalidraw_ui_anchor**: Arm B used MORE tokens than Arm A (23,481 vs 20,659, +13.7%); MCP schema overhead or extra turns outweighed savings.
- **caddy_nl_architecture**: Model ignored all Setu tools in Arm B (`setu_calls=0`) despite Setu MCP being configured.
- **caddy_nl_architecture**: Arm B used MORE tokens than Arm A (23,431 vs 23,033, +1.7%); MCP schema overhead or extra turns outweighed savings.
- **setu_blast_radius**: Model ignored all Setu tools in Arm B (`setu_calls=0`) despite Setu MCP being configured.
- **setu_blast_radius**: Arm B used MORE tokens than Arm A (31,604 vs 28,185, +12.1%); MCP schema overhead or extra turns outweighed savings.
