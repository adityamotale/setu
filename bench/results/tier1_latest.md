# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-25T07:19:47Z`
- `rg` cap: first 50 lines / 16 KiB

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 71 | 180.3 | 1.18 | 2.31 | 0.79 | 10.63 | 90.0% | 80.0% | 0.701 | 0.663 | 738 / 1235 / 2053 |
| ripgrep | Rust | 225 | 619.9 | 4.85 | 3.69 | 1.26 | 19.48 | 100.0% | 70.0% | 0.950 | 0.600 | 1466 / 1354 / 3901 |
| fastapi | Python | 3265 | 7924.8 | 3.00 | 17.44 | 46.54 | 149.60 | 100.0% | 100.0% | 0.950 | 0.870 | 968 / 610 / 610 |
| excalidraw | JS/TS/TSX/CSS/JSON/MD | 1428 | 7670.7 | 1.85 | 24.27 | 1.84 | 76.81 | 100.0% | 70.0% | 0.833 | 0.707 | 1320 / 1557 / 2877 |
| caddy | Go | 763 | 1650.9 | 1.21 | 6.80 | 1.24 | 38.98 | 100.0% | 70.0% | 0.783 | 0.607 | 1325 / 3041 / 31479 |
| jq | C/Headers/Make | 418 | 236.2 | 1.80 | 2.33 | 0.96 | 28.70 | 100.0% | 50.0% | 0.850 | 0.439 | 534 / 1122 / 1122 |
| **overall** | 6 repo(s) | - | - | - | - | **1.47** | **139.92** | **98.3%** | **73.3%** | **0.845** | **0.648** | **1059 / 1486 / 7007** |

Overall byte reduction vs `rg` capped: **28.8%**; vs `rg` raw: **84.9%**.

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 12 | 0.98 | 1.21 | 33.64 | 140.47 | 100.0% | 100.0% | 1.000 | 0.958 | 603 / 117 / 117 |
| prefix_symbol | 12 | 1.04 | 1.24 | 27.81 | 138.12 | 100.0% | 100.0% | 0.861 | 0.861 | 1377 / 157 / 157 |
| nl_concept | 12 | 1.17 | 1.51 | 27.21 | 143.95 | 91.7% | 41.7% | 0.695 | 0.360 | 1692 / 2862 / 4582 |
| trigram_substring | 12 | 0.43 | 0.95 | 28.83 | 140.95 | 100.0% | 33.3% | 0.764 | 0.214 | 1254 / 4030 / 29912 |
| anchored | 12 | 0.50 | 38.70 | 27.95 | 139.71 | 100.0% | 91.7% | 0.903 | 0.845 | 367 / 267 / 267 |
