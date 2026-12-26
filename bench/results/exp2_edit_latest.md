# Tier 3 Real Multi-File Edit & Refactor A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `360s`
- Timestamp (UTC): `2026-12-26T22:37:21Z`

## Init-Time & Build Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` | `build_prewarm_s` |
| --- | ---: | ---: | ---: | ---: |
| `jq` | 10.36 | 0.47 | 8.50 | 0.00 |
| `ripgrep` | 10.31 | 1.14 | 10.11 | 30.25 |
| `setu` | 10.86 | 0.47 | 9.86 | 41.86 |

## Summary (Arm A Baseline vs Arm B + Setu)

| Task | Arm | PASS | Verify | Files | Tokens | Delta % | Net s | Calls | Schema | Input | Output | Thinking | Cache Read |
| --- | --- | :---: | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | PASS | OK | 6/6 | 44220 | - | 79.84 | 17 | 0 | 39287 | 4933 | 925 | 166775 |
| `exp2_setu_extract_signature` | B (+Setu) | FAIL | FAIL | 0/6 | 0 | -100.0% | 0.00 | 0 | 0 | 0 | 0 | 0 | 0 |
| `exp2_ripgrep_refactor` | A (Base) | PASS | OK | 4/4 | 38440 | - | 48.29 | 11 | 0 | 35821 | 2619 | 565 | 121808 |
| `exp2_ripgrep_refactor` | B (+Setu) | PASS | OK | 4/4 | 38609 | +0.4% | 75.89 | 11 | 3 | 35277 | 3332 | 1343 | 128284 |
| `exp2_jq_locfile_init` | A (Base) | PASS | OK | 3/3 | 34583 | - | 166.97 | 11 | 0 | 29083 | 5500 | 2901 | 88409 |
| `exp2_jq_locfile_init` | B (+Setu) | PASS | OK | 3/3 | 38405 | +11.1% | 229.55 | 8 | 2 | 34118 | 4287 | 1987 | 128107 |
| **TOTAL** | A (Base) | 3/3 | - | - | **117243** | - | 295.10 | 39 | 0 | - | - | - | - |
| **TOTAL** | B (+Setu) | 2/3 | - | - | **77014** | **-34.3%** | 305.44 | 19 | 5 | - | - | - | - |

## Edit-Session Tool Phase Breakdown

| Task | Arm | Setu | Grep | ReadFile (Uniq) | Edit | Build/Test | Schema | Other | Total |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp2_setu_extract_signature` | A (Base) | 0 | 2 | 6 (6) | 7 | 2 | 0 | 0 | 17 |
| `exp2_setu_extract_signature` | B (+Setu) | 0 | 0 | 0 (0) | 0 | 0 | 0 | 0 | 0 |
| `exp2_ripgrep_refactor` | A (Base) | 0 | 2 | 4 (4) | 4 | 1 | 0 | 0 | 11 |
| `exp2_ripgrep_refactor` | B (+Setu) | 5 | 0 | 2 (1) | 0 | 1 | 3 | 0 | 11 |
| `exp2_jq_locfile_init` | A (Base) | 0 | 1 | 6 (5) | 3 | 1 | 0 | 0 | 11 |
| `exp2_jq_locfile_init` | B (+Setu) | 2 | 0 | 2 (2) | 0 | 1 | 2 | 1 | 8 |

## Side-by-Side Tool Traces

### `exp2_setu_extract_signature` (`setu`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/extract/common.rs) | (no tool calls) |
| 2 | 2. `run_command` [grep] (rg -n "extract_signature\|MAX_SIGNATURE_CHARS" src/extract/) |  |
| 3 | 3. `run_command` [grep] (grep -rnE "extract_signature\|MAX_SIGNATURE_CHARS" src/extract/) |  |
| 4 | 4. `read_file` [file_read] (src/extract/rust.rs) |  |
| 5 | 5. `read_file` [file_read] (src/extract/python.rs) |  |
| 6 | 6. `read_file` [file_read] (src/extract/js_ts.rs) |  |
| 7 | 7. `read_file` [file_read] (src/extract/go.rs) |  |
| 8 | 8. `read_file` [file_read] (src/extract/c_cpp.rs) |  |
| 9 | 9. `edit_file` [edit] (src/extract/common.rs) |  |
| 10 | 10. `edit_file` [edit] (src/extract/rust.rs) |  |
| 11 | 11. `edit_file` [edit] (src/extract/python.rs) |  |
| 12 | 12. `edit_file` [edit] (src/extract/js_ts.rs) |  |
| 13 | 13. `edit_file` [edit] (src/extract/go.rs) |  |
| 14 | 14. `edit_file` [edit] (src/extract/c_cpp.rs) |  |
| 15 | 15. `run_command` [build_test] (cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) |  |
| 16 | 16. `run_command` [build_test] (cargo fmt && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test) |  |
| 17 | 17. `write_file` [edit] (.local/report.md) |  |

### `exp2_ripgrep_refactor` (`ripgrep`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (crates/printer/src/util.rs) | 1. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 2 | 2. `run_command` [grep] (rg -n "PrinterPath::new" crates/printer/) | 2. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/apply_edits.json) |
| 3 | 3. `run_command` [grep] (git grep -n "PrinterPath" crates/printer/) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `read_file` [file_read] (crates/printer/src/path.rs) | 4. `read_file` [file_read] (crates/printer/src/util.rs) |
| 5 | 5. `read_file` [file_read] (crates/printer/src/standard.rs) | 5. `setu:inspect_symbol` [setu] (PrinterPath::new (crates/printer/src/util.rs)) |
| 6 | 6. `read_file` [file_read] (crates/printer/src/summary.rs) | 6. `setu:search` [setu] (PrinterPath) |
| 7 | 7. `edit_file` [edit] (crates/printer/src/util.rs) | 7. `setu:inspect_symbol` [setu] (symbol_id=3012) |
| 8 | 8. `edit_file` [edit] (crates/printer/src/path.rs) | 8. `read_file` [file_read] (crates/printer/src/util.rs) |
| 9 | 9. `edit_file` [edit] (crates/printer/src/standard.rs) | 9. `setu:inspect_symbol` [setu] (symbol_id=3012) |
| 10 | 10. `edit_file` [edit] (crates/printer/src/summary.rs) | 10. `setu:apply_edits` [setu] (check_diagnostics=true, edits=[{"file":"crates/printer/src/util.rs","new_str":" pub(cra...) |
| 11 | 11. `run_command` [build_test] (cargo test -p grep-printer) | 11. `run_command` [build_test] (cargo test -p grep-printer) |

### `exp2_jq_locfile_init` (`jq`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `read_file` [file_read] (src/locfile.h) | 1. `read_file` [file_read] (src/locfile.h) |
| 2 | 2. `read_file` [file_read] (src/locfile.c) | 2. `read_file` [file_read] (src/locfile.c) |
| 3 | 3. `run_command` [grep] (grep -rn "locfile_init" src/) | 3. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` [file_read] (src/linker.c) | 4. `read_file` [schema_read] (/home/penguin/.gemini/antigravity-cli/mcp/setu/apply_edits.json) |
| 5 | 5. `read_file` [file_read] (src/linker.c) | 5. `setu:inspect_symbol` [setu] (locfile_init (src/locfile.c)) |
| 6 | 6. `read_file` [file_read] (src/execute.c) | 6. `setu:apply_edits` [setu] (check_diagnostics=true, edits=[{"file":"src/locfile.h","new_str":"#include <stddef.h>\n...) |
| 7 | 7. `read_file` [file_read] (src/builtin.c) | 7. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) |
| 8 | 8. `edit_file` [edit] (src/locfile.h) | 8. `manage_task` [other] (Action=status, TaskId=924cbda7-1cd3-4b7e-a1c9-69a4d66d7f8a/task-11) |
| 9 | 9. `edit_file` [edit] (src/locfile.c) |  |
| 10 | 10. `edit_file` [edit] (src/linker.c) |  |
| 11 | 11. `run_command` [build_test] (autoreconf -i && ./configure --disable-maintainer-mode --with-oniguruma=no && make -j4 ...) |  |

