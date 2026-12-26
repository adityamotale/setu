# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-26T08:15:56Z`
- `rg` cap: first 50 lines / 16 KiB

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 79 | 246.5 | 1.26 | 2.50 | 0.84 | 11.61 | 80.0% | 80.0% | 0.617 | 0.608 | 839 / 1203 / 2129 |
| ripgrep | Rust | 225 | 752.9 | 5.45 | 3.69 | 1.43 | 27.74 | 100.0% | 70.0% | 0.950 | 0.606 | 1466 / 1362 / 3901 |
| fastapi | Python | 3265 | 9324.3 | 3.46 | 17.44 | 58.82 | 201.46 | 100.0% | 90.0% | 0.950 | 0.754 | 968 / 610 / 610 |
| excalidraw | JS/TS/TSX/CSS/JSON/MD | 1428 | 8839.0 | 1.80 | 24.27 | 2.15 | 103.09 | 100.0% | 70.0% | 0.833 | 0.707 | 1320 / 1561 / 2877 |
| caddy | Go | 763 | 1782.2 | 1.60 | 6.80 | 1.49 | 46.52 | 100.0% | 60.0% | 0.783 | 0.557 | 1325 / 3042 / 31479 |
| jq | C/Headers/Make | 418 | 316.9 | 2.31 | 2.33 | 1.41 | 41.68 | 100.0% | 70.0% | 0.850 | 0.613 | 534 / 1122 / 1122 |
| **overall** | 6 repo(s) | - | - | - | - | **1.97** | **187.61** | **96.7%** | **73.3%** | **0.831** | **0.641** | **1075 / 1483 / 7020** |

Overall byte reduction vs `rg` capped: **27.5%**; vs `rg` raw: **84.7%**.

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 12 | 1.26 | 1.46 | 43.86 | 198.41 | 100.0% | 100.0% | 1.000 | 0.958 | 603 / 110 / 110 |
| prefix_symbol | 12 | 1.21 | 1.43 | 37.49 | 185.86 | 100.0% | 100.0% | 0.819 | 0.861 | 1421 / 183 / 183 |
| nl_concept | 12 | 1.38 | 1.82 | 35.42 | 180.01 | 83.3% | 33.3% | 0.667 | 0.221 | 1694 / 2821 / 4632 |
| trigram_substring | 12 | 0.46 | 48.14 | 36.19 | 181.65 | 100.0% | 33.3% | 0.764 | 0.248 | 1277 / 4036 / 29906 |
| anchored | 12 | 0.56 | 2.08 | 37.35 | 181.10 | 100.0% | 100.0% | 0.903 | 0.917 | 382 / 267 / 267 |
