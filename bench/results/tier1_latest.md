# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-26T08:55:50Z`
- `rg` cap: first 50 lines / 16 KiB

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 79 | 315.2 | 1.73 | 2.53 | 1.17 | 15.57 | 70.0% | 60.0% | 0.533 | 0.466 | 839 / 1188 / 1927 |
| ripgrep | Rust | 225 | 981.6 | 7.74 | 3.69 | 1.80 | 31.25 | 100.0% | 70.0% | 0.950 | 0.655 | 1466 / 1457 / 3901 |
| fastapi | Python | 3265 | 9521.2 | 3.46 | 17.44 | 51.57 | 168.95 | 100.0% | 100.0% | 0.950 | 0.795 | 968 / 610 / 610 |
| excalidraw | JS/TS/TSX/CSS/JSON/MD | 1428 | 7522.6 | 1.52 | 24.27 | 1.76 | 96.40 | 100.0% | 70.0% | 0.833 | 0.639 | 1320 / 1557 / 2877 |
| caddy | Go | 763 | 1599.5 | 1.22 | 6.80 | 1.21 | 46.01 | 100.0% | 60.0% | 0.783 | 0.574 | 1325 / 3042 / 31479 |
| jq | C/Headers/Make | 418 | 256.7 | 1.87 | 2.33 | 0.97 | 37.29 | 100.0% | 60.0% | 0.850 | 0.520 | 534 / 1122 / 1122 |
| **overall** | 6 repo(s) | - | - | - | - | **1.73** | **151.70** | **95.0%** | **70.0%** | **0.817** | **0.608** | **1076 / 1496 / 6986** |

Overall byte reduction vs `rg` capped: **28.1%**; vs `rg` raw: **84.6%**.

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 12 | 1.05 | 1.78 | 42.65 | 162.78 | 100.0% | 100.0% | 1.000 | 1.000 | 603 / 110 / 110 |
| prefix_symbol | 12 | 1.07 | 1.62 | 29.28 | 155.29 | 91.7% | 91.7% | 0.736 | 0.875 | 1421 / 198 / 198 |
| nl_concept | 12 | 1.31 | 1.66 | 31.99 | 147.61 | 83.3% | 41.7% | 0.667 | 0.232 | 1694 / 2887 / 4448 |
| trigram_substring | 12 | 0.43 | 42.52 | 30.68 | 149.87 | 100.0% | 25.0% | 0.764 | 0.142 | 1277 / 4017 / 29906 |
| anchored | 12 | 0.53 | 1.68 | 31.58 | 147.21 | 100.0% | 91.7% | 0.917 | 0.792 | 382 / 267 / 267 |
