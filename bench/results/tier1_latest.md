# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-26T09:18:02Z`
- `rg` cap: first 50 lines / 16 KiB

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 79 | 315.7 | 1.80 | 2.55 | 1.08 | 14.96 | 70.0% | 60.0% | 0.533 | 0.424 | 716 / 1200 / 1951 |
| ripgrep | Rust | 225 | 964.9 | 7.67 | 3.69 | 1.53 | 27.32 | 100.0% | 70.0% | 0.950 | 0.676 | 1187 / 1448 / 3901 |
| fastapi | Python | 3265 | 8044.2 | 2.79 | 17.44 | 38.87 | 129.19 | 100.0% | 70.0% | 0.950 | 0.740 | 892 / 610 / 610 |
| excalidraw | JS/TS/TSX/CSS/JSON/MD | 1428 | 6476.3 | 1.42 | 24.27 | 1.22 | 76.43 | 100.0% | 70.0% | 0.833 | 0.639 | 1081 / 1581 / 2877 |
| caddy | Go | 763 | 1445.3 | 1.16 | 6.80 | 0.85 | 38.37 | 100.0% | 70.0% | 0.783 | 0.612 | 1071 / 3052 / 31479 |
| jq | C/Headers/Make | 418 | 227.1 | 1.73 | 2.44 | 0.75 | 28.67 | 100.0% | 50.0% | 0.700 | 0.441 | 504 / 1122 / 1122 |
| **overall** | 6 repo(s) | - | - | - | - | **1.45** | **107.33** | **95.0%** | **65.0%** | **0.792** | **0.589** | **908 / 1502 / 6990** |

Overall byte reduction vs `rg` capped: **39.5%**; vs `rg` raw: **87.0%**.

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 12 | 0.83 | 1.50 | 31.07 | 123.46 | 100.0% | 100.0% | 0.958 | 0.847 | 541 / 110 / 110 |
| prefix_symbol | 12 | 0.75 | 1.40 | 26.26 | 108.37 | 91.7% | 91.7% | 0.694 | 0.833 | 1191 / 198 / 198 |
| nl_concept | 12 | 0.91 | 1.38 | 27.34 | 106.68 | 83.3% | 16.7% | 0.646 | 0.162 | 1352 / 2912 / 4468 |
| trigram_substring | 12 | 0.35 | 0.91 | 25.44 | 106.22 | 100.0% | 25.0% | 0.743 | 0.256 | 1116 / 4023 / 29906 |
| anchored | 12 | 0.46 | 32.25 | 25.75 | 104.71 | 100.0% | 91.7% | 0.917 | 0.845 | 343 / 267 / 267 |
