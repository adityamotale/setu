# Tier 3 Real Multi-File Edit & Refactor A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `360s`
- Timestamp (UTC): `2026-12-26T21:57:56Z`

## Init-Time & Build Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` | `build_prewarm_s` |
| --- | ---: | ---: | ---: | ---: |
| `jq` | 10.29 | 0.80 | 9.85 | 0.00 |
| `ripgrep` | 8.80 | 1.33 | 9.04 | 31.38 |
| `setu` | 9.55 | 0.48 | 10.36 | 40.85 |

## Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | PASS | Verify | Files | Tokens | Delta % | Net s | Calls | Schema | Input | Output | Thinking | Cache Read |
| --- | --- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | PASS | OK | 6/6 | 45494 | - | 106.79 | 17 | 0 | 40477 | 5017 | 1084 | 174137 |
| `exp2_setu_extract_signature` | B (+Setu) | PASS | OK | 6/6 | 49527 | +8.9% | 121.13 | 20 | 2 | 44310 | 5217 | 1201 | 217293 |
| `exp2_ripgrep_refactor` | A (Base) | PASS | OK | 4/4 | 35291 | - | 48.54 | 8 | 0 | 32726 | 2565 | 893 | 98472 |
| `exp2_ripgrep_refactor` | B (+Setu) | PASS | OK | 4/4 | 35507 | +0.6% | 71.22 | 12 | 2 | 32879 | 2628 | 716 | 105657 |
| `exp2_jq_locfile_init` | A (Base) | PASS | OK | 3/3 | 38324 | - | 185.48 | 11 | 0 | 33316 | 5008 | 2468 | 104719 |
| `exp2_jq_locfile_init` | B (+Setu) | PASS | OK | 3/3 | 40646 | +6.1% | 174.50 | 11 | 2 | 35165 | 5481 | 3038 | 130471 |
| **TOTAL** | A (Base) | 3/3 | - | - | **119109** | - | 340.81 | 36 | 0 | - | - | - | - |
| **TOTAL** | B (+Setu) | 3/3 | - | - | **125680** | **+5.5%** | 366.85 | 43 | 6 | - | - | - | - |

## Edit-Session Tool Phase Breakdown

| Task | Arm | Setu | Grep | ReadFile (Uniq) | Edit | Build/Test | Schema | Other | Total |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | 0 | 2 | 6 (6) | 7 | 2 | 0 | 0 | 17 |
| `exp2_setu_extract_signature` | B (+Setu) | 1 | 2 | 6 (6) | 7 | 2 | 2 | 0 | 20 |
| `exp2_ripgrep_refactor` | A (Base) | 0 | 2 | 1 (1) | 4 | 1 | 0 | 0 | 8 |
| `exp2_ripgrep_refactor` | B (+Setu) | 4 | 0 | 1 (1) | 4 | 1 | 2 | 0 | 12 |
| `exp2_jq_locfile_init` | A (Base) | 0 | 2 | 5 (5) | 3 | 1 | 0 | 0 | 11 |
| `exp2_jq_locfile_init` | B (+Setu) | 3 | 0 | 2 (2) | 3 | 1 | 2 | 0 | 11 |

## Side-by-Side Tool Traces

### `exp2_setu_extract_signature` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/extract/common.rs) | 1. `read_file` [file_read] (src/extract/common.rs) |
| 2 | 2. `run_command` [grep] (grep -rn "extract_signature" src/extract/) | 2. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` [file_read] (src/extract/rust.rs) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` [file_read] (src/extract/python.rs) | 4. `setu:inspect_symbol` [setu] (extract_signature (src/extract/common.rs)) |
| 5 | 5. `read_file` [file_read] (src/extract/js_ts.rs) | 5. `run_command` [grep] (rg -n extract_signature src/extract/) |
| 6 | 6. `read_file` [file_read] (src/extract/go.rs) | 6. `run_command` [grep] (grep -rn extract_signature src/extract/) |
| 7 | 7. `read_file` [file_read] (src/extract/c_cpp.rs) | 7. `read_file` [file_read] (src/extract/rust.rs) |
| 8 | 8. `run_command` [grep] (grep -rn "extract_signature\\|MAX_SIGNATURE_CHARS" src/) | 8. `read_file` [file_read] (src/extract/python.rs) |
| 9 | 9. `edit_file` [edit] (src/extract/common.rs) | 9. `read_file` [file_read] (src/extract/js_ts.rs) |
| 10 | 10. `edit_file` [edit] (src/extract/rust.rs) | 10. `read_file` [file_read] (src/extract/go.rs) |
| 11 | 11. `edit_file` [edit] (src/extract/python.rs) | 11. `read_file` [file_read] (src/extract/c_cpp.rs) |
| 12 | 12. `edit_file` [edit] (src/extract/js_ts.rs) | 12. `edit_file` [edit] (src/extract/common.rs) |
| 13 | 13. `edit_file` [edit] (src/extract/go.rs) | 13. `edit_file` [edit] (src/extract/rust.rs) |
| 14 | 14. `edit_file` [edit] (src/extract/c_cpp.rs) | 14. `edit_file` [edit] (src/extract/python.rs) |
| 15 | 15. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) | 15. `edit_file` [edit] (src/extract/js_ts.rs) |
| 16 | 16. `run_command` [build_test] (cargo fmt && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) | 16. `edit_file` [edit] (src/extract/go.rs) |
| 17 | 17. `write_file` [edit] (.local/report.md) | 17. `edit_file` [edit] (src/extract/c_cpp.rs) |
| 18 |  | 18. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) |
| 19 |  | 19. `run_command` [build_test] (cargo fmt && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) |
| 20 |  | 20. `write_file` [edit] (.local/report.md) |

### `exp2_ripgrep_refactor` (`ripgrep`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` [grep] (rg -n "PrinterPath::new") | 1. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 2 | 2. `read_file` [file_read] (crates/printer/src/util.rs) | 2. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `run_command` [grep] (git grep -n "PrinterPath::new\\|with_separator\\|with_escape" crates/printer/) | 3. `read_file` [file_read] (crates/printer/src/util.rs) |
| 4 | 4. `edit_file` [edit] (crates/printer/src/util.rs) | 4. `setu:inspect_symbol` [setu] (new (crates/printer/src/util.rs)) |
| 5 | 5. `edit_file` [edit] (crates/printer/src/path.rs) | 5. `setu:search` [setu] (PrinterPath::new) |
| 6 | 6. `edit_file` [edit] (crates/printer/src/standard.rs) | 6. `setu:inspect_symbol` [setu] (symbol_id=3012) |
| 7 | 7. `edit_file` [edit] (crates/printer/src/summary.rs) | 7. `setu:search` [setu] (PrinterPath::new) |
| 8 | 8. `run_command` [build_test] (cargo test -p grep-printer) | 8. `edit_file` [edit] (crates/printer/src/util.rs) |
| 9 |  | 9. `edit_file` [edit] (crates/printer/src/path.rs) |
| 10 |  | 10. `edit_file` [edit] (crates/printer/src/standard.rs) |
| 11 |  | 11. `edit_file` [edit] (crates/printer/src/summary.rs) |
| 12 |  | 12. `run_command` [build_test] (cargo test -p grep-printer) |

### `exp2_jq_locfile_init` (`jq`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/locfile.h) | 1. `read_file` [file_read] (src/locfile.h) |
| 2 | 2. `read_file` [file_read] (src/locfile.c) | 2. `read_file` [file_read] (src/locfile.c) |
| 3 | 3. `run_command` [grep] (git grep -n locfile_init) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `read_file` [file_read] (src/builtin.c) | 4. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 5 | 5. `read_file` [file_read] (src/execute.c) | 5. `setu:inspect_symbol` [setu] (locfile_init (src/locfile.c)) |
| 6 | 6. `read_file` [file_read] (src/linker.c) | 6. `setu:search` [setu] (jv_string_length_bytes) |
| 7 | 7. `run_command` [grep] (git grep -n "int jv_string_length_bytes" src/) | 7. `setu:search` [setu] (locfile_init) |
| 8 | 8. `edit_file` [edit] (src/locfile.h) | 8. `edit_file` [edit] (src/locfile.h) |
| 9 | 9. `edit_file` [edit] (src/locfile.c) | 9. `edit_file` [edit] (src/locfile.c) |
| 10 | 10. `edit_file` [edit] (src/linker.c) | 10. `edit_file` [edit] (src/linker.c) |
| 11 | 11. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) | 11. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) |

