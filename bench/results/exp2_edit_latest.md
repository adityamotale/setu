# Tier 3 Real Multi-File Edit & Refactor A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `360s`
- Timestamp (UTC): `2026-12-26T18:31:17Z`

## Init-Time & Build Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` | `build_prewarm_s` |
| --- | ---: | ---: | ---: | ---: |
| `jq` | 8.93 | 0.38 | 10.44 | 0.00 |
| `ripgrep` | 8.99 | 0.92 | 8.80 | 12.57 |
| `setu` | 9.51 | 0.32 | 9.40 | 16.26 |

## Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | PASS | Verify | Files | Tokens | Delta % | Net s | Calls | Schema | Input | Output | Thinking | Cache Read |
| --- | --- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | PASS | OK | 6/6 | 45093 | - | 58.67 | 17 | 0 | 39695 | 5398 | 1383 | 172685 |
| `exp2_setu_extract_signature` | B (+Setu) | PASS | OK | 6/6 | 41506 | -8.0% | 67.59 | 17 | 2 | 36570 | 4936 | 1357 | 152968 |
| `exp2_ripgrep_refactor` | A (Base) | PASS | OK | 4/4 | 32375 | - | 32.45 | 12 | 0 | 29799 | 2576 | 495 | 85186 |
| `exp2_ripgrep_refactor` | B (+Setu) | PASS | OK | 4/4 | 37045 | +14.4% | 44.27 | 13 | 2 | 34322 | 2723 | 746 | 106587 |
| `exp2_jq_locfile_init` | A (Base) | FAIL | OK | 3/5 | 37790 | - | 95.91 | 12 | 0 | 33139 | 4651 | 2120 | 102850 |
| `exp2_jq_locfile_init` | B (+Setu) | FAIL | OK | 3/5 | 40380 | +6.9% | 111.42 | 14 | 2 | 35354 | 5026 | 2427 | 143792 |
| **TOTAL** | A (Base) | 2/3 | - | - | **115258** | - | 187.03 | 41 | 0 | - | - | - | - |
| **TOTAL** | B (+Setu) | 2/3 | - | - | **118931** | **+3.2%** | 223.28 | 44 | 6 | - | - | - | - |

## Edit-Session Tool Phase Breakdown

| Task | Arm | Setu | Grep | ReadFile (Uniq) | Edit | Build/Test | Schema | Other | Total |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | 0 | 1 | 6 (6) | 8 | 2 | 0 | 0 | 17 |
| `exp2_setu_extract_signature` | B (+Setu) | 1 | 0 | 6 (6) | 6 | 2 | 2 | 0 | 17 |
| `exp2_ripgrep_refactor` | A (Base) | 0 | 2 | 5 (4) | 4 | 1 | 0 | 0 | 12 |
| `exp2_ripgrep_refactor` | B (+Setu) | 5 | 0 | 1 (1) | 4 | 1 | 2 | 0 | 13 |
| `exp2_jq_locfile_init` | A (Base) | 0 | 2 | 6 (5) | 3 | 1 | 0 | 0 | 12 |
| `exp2_jq_locfile_init` | B (+Setu) | 2 | 1 | 5 (5) | 3 | 1 | 2 | 0 | 14 |

## Side-by-Side Tool Traces

### `exp2_setu_extract_signature` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/extract/common.rs) | 1. `read_file` [file_read] (src/extract/common.rs) |
| 2 | 2. `run_command` [grep] (grep -rn "extract_signature" src/extract/) | 2. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` [file_read] (src/extract/rust.rs) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `read_file` [file_read] (src/extract/python.rs) | 4. `setu:inspect_symbol` [setu] (extract_signature (src/extract/common.rs)) |
| 5 | 5. `read_file` [file_read] (src/extract/js_ts.rs) | 5. `read_file` [file_read] (src/extract/c_cpp.rs) |
| 6 | 6. `read_file` [file_read] (src/extract/go.rs) | 6. `read_file` [file_read] (src/extract/go.rs) |
| 7 | 7. `read_file` [file_read] (src/extract/c_cpp.rs) | 7. `read_file` [file_read] (src/extract/js_ts.rs) |
| 8 | 8. `edit_file` [edit] (src/extract/common.rs) | 8. `read_file` [file_read] (src/extract/python.rs) |
| 9 | 9. `edit_file` [edit] (src/extract/rust.rs) | 9. `read_file` [file_read] (src/extract/rust.rs) |
| 10 | 10. `edit_file` [edit] (src/extract/python.rs) | 10. `edit_file` [edit] (src/extract/common.rs) |
| 11 | 11. `edit_file` [edit] (src/extract/js_ts.rs) | 11. `edit_file` [edit] (src/extract/c_cpp.rs) |
| 12 | 12. `edit_file` [edit] (src/extract/go.rs) | 12. `edit_file` [edit] (src/extract/go.rs) |
| 13 | 13. `edit_file` [edit] (src/extract/c_cpp.rs) | 13. `edit_file` [edit] (src/extract/js_ts.rs) |
| 14 | 14. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) | 14. `edit_file` [edit] (src/extract/python.rs) |
| 15 | 15. `edit_file` [edit] (src/extract/common.rs) | 15. `edit_file` [edit] (src/extract/rust.rs) |
| 16 | 16. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) | 16. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) |
| 17 | 17. `write_file` [edit] (.local/report.md) | 17. `run_command` [build_test] (cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test) |

### `exp2_ripgrep_refactor` (`ripgrep`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` [grep] (rg -n 'PrinterPath::new' crates/printer/) | 1. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` [file_read] (crates/printer/src/util.rs) | 2. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `run_command` [grep] (grep -rn 'PrinterPath' crates/printer/) | 3. `read_file` [file_read] (crates/printer/src/util.rs) |
| 4 | 4. `read_file` [file_read] (crates/printer/src/util.rs) | 4. `setu:inspect_symbol` [setu] (new (crates/printer/src/util.rs)) |
| 5 | 5. `read_file` [file_read] (crates/printer/src/summary.rs) | 5. `setu:search` [setu] (limit=50, path_prefix=crates/printer/src) |
| 6 | 6. `read_file` [file_read] (crates/printer/src/standard.rs) | 6. `setu:inspect_symbol` [setu] (symbol_id=3012) |
| 7 | 7. `read_file` [file_read] (crates/printer/src/path.rs) | 7. `setu:inspect_symbol` [setu] (symbol_id=3013) |
| 8 | 8. `edit_file` [edit] (crates/printer/src/util.rs) | 8. `setu:inspect_symbol` [setu] (symbol_id=3014) |
| 9 | 9. `edit_file` [edit] (crates/printer/src/summary.rs) | 9. `edit_file` [edit] (crates/printer/src/util.rs) |
| 10 | 10. `edit_file` [edit] (crates/printer/src/standard.rs) | 10. `edit_file` [edit] (crates/printer/src/path.rs) |
| 11 | 11. `edit_file` [edit] (crates/printer/src/path.rs) | 11. `edit_file` [edit] (crates/printer/src/standard.rs) |
| 12 | 12. `run_command` [build_test] (cargo test -p grep-printer) | 12. `edit_file` [edit] (crates/printer/src/summary.rs) |
| 13 |  | 13. `run_command` [build_test] (cargo test -p grep-printer) |

### `exp2_jq_locfile_init` (`jq`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/locfile.h) | 1. `read_file` [file_read] (src/locfile.h) |
| 2 | 2. `read_file` [file_read] (src/locfile.c) | 2. `read_file` [file_read] (src/locfile.c) |
| 3 | 3. `run_command` [grep] (grep -rn "locfile_init" src/) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `read_file` [file_read] (src/linker.c) | 4. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 5 | 5. `read_file` [file_read] (src/linker.c) | 5. `setu:inspect_symbol` [setu] (locfile_init) |
| 6 | 6. `read_file` [file_read] (src/execute.c) | 6. `setu:search` [setu] (locfile_init) |
| 7 | 7. `read_file` [file_read] (src/builtin.c) | 7. `run_command` [grep] (grep -rn locfile_init src/) |
| 8 | 8. `run_command` [grep] (grep -n "jv_string_length_bytes" src/jv.h) | 8. `read_file` [file_read] (src/linker.c) |
| 9 | 9. `edit_file` [edit] (src/locfile.h) | 9. `read_file` [file_read] (src/execute.c) |
| 10 | 10. `edit_file` [edit] (src/locfile.c) | 10. `read_file` [file_read] (src/builtin.c) |
| 11 | 11. `edit_file` [edit] (src/linker.c) | 11. `edit_file` [edit] (src/locfile.h) |
| 12 | 12. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) | 12. `edit_file` [edit] (src/locfile.c) |
| 13 |  | 13. `edit_file` [edit] (src/linker.c) |
| 14 |  | 14. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) |

