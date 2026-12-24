# Tier 1 Multi-Language Benchmark Report

- Binary: `/home/penguin/setu/target/release/setu`
- Timestamp (UTC): `2026-12-24T18:17:34Z`
- `rg` cap: first 50 lines / 16 KiB
- Note: `rg` baseline skipped (`--skip-rg`)

## Summary by Repository

| Repo | Ecosystem | Files | Cold Index (ms) | Warm Map (ms) | Index (MiB) | Setu p95 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| setu | Rust | 61 | 289.5 | 6.92 | 0.83 | 6.34 | n/a | 90.0% | n/a | 0.701 | n/a | 1063 / n/a / n/a |
| **overall** | 1 repo(s) | - | - | - | - | **6.34** | **n/a** | **90.0%** | **n/a** | **0.701** | **n/a** | **1063 / n/a / n/a** |

## Breakdown by Category

| Category | Queries | Setu p50 (ms) | Setu p95 (ms) | rg p50 (ms) | rg p95 (ms) | Setu R@5 | rg R@5 | Setu MRR | rg MRR | Avg Bytes (Setu / rg cap / rg raw) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| exact_symbol | 2 | 6.11 | 6.12 | n/a | n/a | 100.0% | n/a | 1.000 | n/a | 1361 / n/a / n/a |
| prefix_symbol | 2 | 5.83 | 6.10 | n/a | n/a | 100.0% | n/a | 1.000 | n/a | 1172 / n/a / n/a |
| nl_concept | 2 | 6.33 | 6.44 | n/a | n/a | 50.0% | n/a | 0.171 | n/a | 1546 / n/a / n/a |
| trigram_substring | 2 | 5.75 | 5.89 | n/a | n/a | 100.0% | n/a | 0.667 | n/a | 407 / n/a / n/a |
| anchored | 2 | 5.82 | 5.83 | n/a | n/a | 100.0% | n/a | 0.667 | n/a | 830 / n/a / n/a |
