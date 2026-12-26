# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-26T21:41:31Z`
- `rg` cap: first 50 lines / 16 KiB

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 87 | 547.9 | 3.26 | 2.67 | 2.21 | 29.49 | 70.0% | 70.0% | 0.533 | 0.450 | 722 / 1296 / 2722 |
| ripgrep | Rust | 225 | 1483.1 | 11.32 | 3.69 | 20.17 | 413.78 | 100.0% | 70.0% | 0.950 | 0.667 | 1187 / 1374 / 3901 |
| fastapi | Python | 3265 | 16735.7 | 6.29 | 17.44 | 220.53 | 416.57 | 100.0% | 100.0% | 0.950 | 0.800 | 892 / 610 / 610 |
| excalidraw | JS/TS/TSX/CSS/JSON/MD | 1428 | 16886.5 | 4.35 | 24.27 | 49.33 | 197.95 | 100.0% | 70.0% | 0.833 | 0.707 | 1081 / 1668 / 2877 |
| caddy | Go | 763 | 3420.6 | 3.82 | 6.80 | 2.63 | 104.51 | 100.0% | 60.0% | 0.783 | 0.557 | 1071 / 1915 / 31479 |
| jq | C/Headers/Make | 418 | 664.0 | 5.05 | 2.44 | 2.28 | 81.71 | 100.0% | 60.0% | 0.700 | 0.585 | 504 / 1122 / 1122 |
| **overall** | 6 repo(s) | - | - | - | - | **36.42** | **354.46** | **95.0%** | **71.7%** | **0.792** | **0.628** | **910 / 1331 / 7118** |

Overall byte reduction vs `rg` capped: **31.7%**; vs `rg` raw: **87.2%**.

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 12 | 2.49 | 3.55 | 107.82 | 546.10 | 100.0% | 100.0% | 0.958 | 0.889 | 541 / 111 / 111 |
| prefix_symbol | 12 | 2.25 | 103.08 | 70.64 | 329.74 | 91.7% | 91.7% | 0.694 | 0.833 | 1196 / 210 / 210 |
| nl_concept | 12 | 2.46 | 2.98 | 71.12 | 311.47 | 83.3% | 41.7% | 0.646 | 0.325 | 1352 / 2829 / 5042 |
| trigram_substring | 12 | 1.07 | 143.97 | 69.89 | 321.64 | 100.0% | 33.3% | 0.743 | 0.301 | 1116 / 3236 / 29963 |
| anchored | 12 | 1.23 | 3.28 | 70.74 | 366.04 | 100.0% | 91.7% | 0.917 | 0.790 | 343 / 267 / 267 |
