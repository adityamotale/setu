# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `300s`
- Timestamp (UTC): `2026-12-26T22:11:49Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 10.46 | 2.96 | 10.36 |
| `excalidraw` | 8.80 | 13.49 | 10.36 |
| `fastapi` | 9.05 | 13.47 | 10.41 |
| `jq` | 8.56 | 0.48 | 9.05 |
| `ripgrep` | 9.41 | 1.24 | 9.10 |
| `setu` | 10.20 | 0.51 | 10.25 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp1_discover_setu` | `deep_discovery` | A (Base) | PASS | 42570 | - | 13 | 0 | 48.87 | 38.67 | 1 | 6 | 39404 | 3166 | 1572 | 145557 |
| `exp1_discover_setu` | `deep_discovery` | B (+Setu) | PASS | 36766 | -13.6% | 14 | 2 | 53.12 | 42.87 | 1 | 9 | 33850 | 2916 | 1379 | 121041 |
| `exp1_discover_ripgrep` | `deep_discovery` | A (Base) | PASS | 50222 | - | 19 | 0 | 61.23 | 51.82 | 1 | 7 | 45857 | 4365 | 2217 | 232310 |
| `exp1_discover_ripgrep` | `deep_discovery` | B (+Setu) | PASS | 37482 | -25.4% | 12 | 6 | 52.37 | 43.27 | 1 | 5 | 34524 | 2958 | 1377 | 108923 |
| `exp1_discover_fastapi` | `deep_discovery` | A (Base) | PASS | 56952 | - | 12 | 0 | 89.33 | 80.28 | 1 | 2 | 50818 | 6134 | 3002 | 252685 |
| `exp1_discover_fastapi` | `deep_discovery` | B (+Setu) | PASS | 63476 | +11.5% | 18 | 7 | 84.11 | 73.70 | 1 | 10 | 59086 | 4390 | 2225 | 154905 |
| `exp1_discover_excalidraw` | `deep_discovery` | A (Base) | PASS | 44968 | - | 14 | 0 | 68.60 | 59.80 | 1 | 6 | 40578 | 4390 | 2008 | 159953 |
| `exp1_discover_excalidraw` | `deep_discovery` | B (+Setu) | PASS | 43136 | -4.1% | 15 | 4 | 44.86 | 34.50 | 1 | 8 | 39876 | 3260 | 1444 | 155760 |
| `exp1_discover_caddy` | `deep_discovery` | A (Base) | PASS | 35791 | - | 12 | 0 | 41.18 | 30.72 | 1 | 6 | 31973 | 3818 | 2028 | 98897 |
| `exp1_discover_caddy` | `deep_discovery` | B (+Setu) | PASS | 36929 | +3.2% | 15 | 3 | 40.55 | 30.19 | 1 | 9 | 33393 | 3536 | 1713 | 121092 |
| `exp1_discover_jq` | `deep_discovery` | A (Base) | PASS | 36618 | - | 12 | 0 | 36.67 | 28.11 | 1 | 8 | 33712 | 2906 | 1677 | 116554 |
| `exp1_discover_jq` | `deep_discovery` | B (+Setu) | PASS | 39779 | +8.6% | 14 | 5 | 41.65 | 32.60 | 1 | 8 | 35709 | 4070 | 2454 | 137213 |
| **TOTAL** | all | A (Base) | 6/6 | **267121** | - | 82 | 0 | 345.88 | 289.40 | 6 | 35 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 6/6 | **257568** | **-3.6%** | 88 | 27 | 316.66 | 257.13 | 6 | 49 | - | - | - | - |

## Discovery Contract Summary

| Task | Repo | Arm | Contract | Target Symbol | Verified/Reported Callers | Distinct Prod Files | Schema Reads | Notes |
| --- | --- | --- | :---: | --- | ---: | ---: | ---: | --- |
| `exp1_discover_setu` | `setu` | A (Base) | PASS | `extract_signature` | 5/5 | 5 | 0 | ok |
| `exp1_discover_setu` | `setu` | B (+Setu) | PASS | `extract_signature` | 5/5 | 5 | 3 | ok |
| `exp1_discover_ripgrep` | `ripgrep` | A (Base) | PASS | `find_iter_at_in_context` | 3/3 | 3 | 0 | ok |
| `exp1_discover_ripgrep` | `ripgrep` | B (+Setu) | PASS | `PrinterPath::new` | 3/3 | 3 | 3 | ok |
| `exp1_discover_fastapi` | `fastapi` | A (Base) | PASS | `lenient_issubclass` | 31/31 | 5 | 0 | ok |
| `exp1_discover_fastapi` | `fastapi` | B (+Setu) | PASS | `is_body_allowed_for_status_code` | 5/5 | 3 | 3 | ok |
| `exp1_discover_excalidraw` | `excalidraw` | A (Base) | PASS | `updateFrameMembershipOfSelectedElements` | 6/6 | 5 | 0 | ok |
| `exp1_discover_excalidraw` | `excalidraw` | B (+Setu) | PASS | `prepareElementsForExport` | 4/4 | 3 | 3 | ok |
| `exp1_discover_caddy` | `caddy` | A (Base) | PASS | `ExpandRoot` | 5/5 | 5 | 0 | ok |
| `exp1_discover_caddy` | `caddy` | B (+Setu) | PASS | `ExpandRoot` | 5/5 | 5 | 3 | ok |
| `exp1_discover_jq` | `jq` | A (Base) | PASS | `locfile_init` | 4/4 | 3 | 0 | ok |
| `exp1_discover_jq` | `jq` | B (+Setu) | PASS | `locfile_init` | 4/4 | 3 | 3 | ok |

## Side-by-Side Tool Traces

### `exp1_discover_setu` (`setu` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (find src tests -type f 2>/dev/null \| sort) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (grep -rn 'pub(crate) fn ' src/ \| head -n 60) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `run_command` (for sym in extract_signature push_anchor strip_quotes detect_language read_source_file ...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `run_command` (grep -rn 'extract_signature' src/ tests/) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `read_file` (src/extract/common.rs) | 5. `setu:inspect_symbol` (direction=incoming, max_edges=50) |
| 6 | 6. `read_file` (src/extract/rust.rs) | 6. `read_file` (src/extract/common.rs) |
| 7 | 7. `read_file` (src/extract/go.rs) | 7. `read_file` (src/extract/c_cpp.rs) |
| 8 | 8. `read_file` (src/extract/c_cpp.rs) | 8. `read_file` (src/extract/go.rs) |
| 9 | 9. `read_file` (src/extract/python.rs) | 9. `read_file` (src/extract/js_ts.rs) |
| 10 | 10. `read_file` (src/extract/js_ts.rs) | 10. `read_file` (src/extract/python.rs) |
| 11 | 11. `read_file` (src/extract/common.rs) | 11. `read_file` (src/extract/rust.rs) |
| 12 | 12. `read_file` (src/extract/common.rs) | 12. `read_file` (src/extract/common.rs) |
| 13 | 13. `read_file` (src/extract/common.rs) | 13. `run_command` (rg -n "extract_signature" src/) |
| 14 |  | 14. `run_command` (grep -rn "extract_signature" src/) |

### `exp1_discover_ripgrep` (`ripgrep` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (ls -la && ls -la crates/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (ls -la crates/core/ && ls -la crates/core/flags/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (crates/core/haystack.rs) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (crates/core/search.rs) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `run_command` (grep -rn "BinaryDetection::" crates/ --include="*.rs" \| grep -v "test" \| head -n 40) | 5. `setu:inspect_symbol` (include_code=false, queries=["PrinterPath::new","from_sink_match","from_sink_context","...) |
| 6 | 6. `run_command` (grep -rn "DecompressionReaderBuilder\\|CommandReaderBuilder\\|resolve_binary\\|stdout\\|std...) | 6. `setu:inspect_symbol` (PrinterPath::new) |
| 7 | 7. `run_command` (ls -la crates/printer/src/) | 7. `setu:search` (PrinterPath) |
| 8 | 8. `run_command` (grep -n "pub(crate) fn \\|pub fn " crates/printer/src/util.rs crates/printer/src/path.rs) | 8. `read_file` (crates/printer/src/util.rs) |
| 9 | 9. `run_command` (grep -rn "find_iter_at_in_context\\|trim_line_terminator\\|from_sink_match\\|PrinterPath::...) | 9. `read_file` (crates/printer/src/util.rs) |
| 10 | 10. `read_file` (crates/printer/src/util.rs) | 10. `setu:search` (PathPrinter) |
| 11 | 11. `read_file` (crates/printer/src/json.rs) | 11. `read_file` (crates/printer/Cargo.toml) |
| 12 | 12. `read_file` (crates/printer/src/standard.rs) | 12. `setu:search` (tests) |
| 13 | 13. `read_file` (crates/printer/src/summary.rs) |  |
| 14 | 14. `run_command` (grep -rn "impl<" crates/printer/src/json.rs crates/printer/src/standard.rs crates/print...) |  |
| 15 | 15. `run_command` (grep -rn "find_iter_at_in_context" . --include="*.rs") |  |
| 16 | 16. `read_file` (crates/printer/src/standard.rs) |  |
| 17 | 17. `read_file` (crates/printer/src/summary.rs) |  |
| 18 | 18. `read_file` (crates/printer/Cargo.toml) |  |
| 19 | 19. `run_command` (grep -n "#\[cfg(test)\]" crates/printer/src/*.rs && ls -la crates/printer/) |  |

### `exp1_discover_fastapi` (`fastapi` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (ls fastapi/ && grep -rn "^def " fastapi/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (for sym in get_authorization_scheme_param validate_max_body_size get_body_size_limit ge...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (for sym in is_scalar_field get_schema_from_model_field get_model_fields get_cached_mode...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (grep -rn "field_annotation_is_scalar" fastapi/ && echo "---" && grep -rn "lenient_issub...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `read_file` (fastapi/_compat/shared.py) | 5. `setu:inspect_symbol` (direction=incoming, include_code=false) |
| 6 | 6. `run_command` (grep -rn "lenient_issubclass" . --exclude-dir=.git --exclude-dir=.venv --exclude-dir=__...) | 6. `setu:inspect_symbol` (direction=incoming, include_code=false) |
| 7 | 7. `run_command` (python3 -c ' import ast, pathlib files = [ "fastapi/_compat/shared.py", "fastapi/_compa...) | 7. `setu:search` (is_body_allowed_for_status_code) |
| 8 | 8. `run_command` (grep -rn "\.lenient_issubclass" fastapi/ \|\| echo "None") | 8. `read_file` (fastapi/utils.py) |
| 9 | 9. `run_command` (ls tests/ \| grep -E "compat\|response_class\|sse\|body_embed\|form_model\|dependency\|openapi...) | 9. `read_file` (fastapi/exception_handlers.py) |
| 10 | 10. `run_command` (which pytest && pytest --version && python3 --version) | 10. `read_file` (fastapi/openapi/utils.py) |
| 11 | 11. `run_command` (ls -la .venv/bin/pytest 2>/dev/null; head -n 5 scripts/test.sh 2>/dev/null) | 11. `read_file` (fastapi/routing.py) |
| 12 | 12. `read_file` (scripts/test.sh) | 12. `read_file` (fastapi/routing.py) |
| 13 |  | 13. `setu:search` (include_code=false, include_tests=true) |
| 14 |  | 14. `read_file` (tests/test_response_set_response_code_empty.py) |
| 15 |  | 15. `setu:search` (include_code=true, include_tests=true) |
| 16 |  | 16. `read_file` (tests/test_starlette_exception.py) |
| 17 |  | 17. `read_file` (tests/test_response_change_status_code.py) |
| 18 |  | 18. `setu:search` (Status code) |

### `exp1_discover_excalidraw` (`excalidraw` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "^export (function\|const) " packages/element/src/ \| head -n 60 && echo "---TEST S...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (grep -rnE "^export (function\|const) " packages/element/src/ \| head -n 60 && echo "---TE...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (for sym in addElementsToFrame removeElementsFromFrame replaceAllElementsInFrame updateF...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (for sym in addElementsToFrame shouldApplyFrameClip updateFrameMembershipOfSelectedEleme...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 5 | 5. `run_command` (grep -rn --include='*.ts' --include='*.tsx' --include='*.js' --include='*.jsx' --exclud...) | 5. `setu:get_repo_map` (include_tests=false, max_tokens=1000) |
| 6 | 6. `read_file` (packages/element/src/frame.ts) | 6. `setu:inspect_symbol` (direction=incoming, include_code=false) |
| 7 | 7. `read_file` (packages/excalidraw/components/App.selectionTool.ts) | 7. `setu:search` (include_tests=true, limit=25) |
| 8 | 8. `read_file` (packages/excalidraw/components/App.tsx) | 8. `run_command` (rg -n '\b(prepareElementsForExport\|exportCanvas\|loadFromBlob\|resizeImageFile)\b' --glob...) |
| 9 | 9. `read_file` (packages/excalidraw/actions/actionFlip.ts) | 9. `run_command` (git grep -n -E '\b(prepareElementsForExport\|exportCanvas\|loadFromBlob\|resizeImageFile)\b') |
| 10 | 10. `read_file` (packages/excalidraw/actions/actionDistribute.tsx) | 10. `read_file` (packages/excalidraw/data/index.ts) |
| 11 | 11. `read_file` (packages/excalidraw/actions/actionAlign.tsx) | 11. `read_file` (packages/excalidraw/actions/actionClipboard.tsx) |
| 12 | 12. `run_command` (grep -nE "^\s+(private \|public \|protected )?[a-zA-Z0-9_]+\s*=\s*\(\|^\s+(private \|public...) | 12. `read_file` (packages/excalidraw/components/ImageExportDialog.tsx) |
| 13 | 13. `run_command` (grep -nE "^ (private \|public \|protected )?[a-zA-Z0-9_]+\s*=?\s*\(" packages/excalidraw/...) | 13. `read_file` (packages/excalidraw/data/resave.ts) |
| 14 | 14. `run_command` (grep -nE "^ (private \|public \|protected )?[a-zA-Z0-9_]+" packages/excalidraw/components...) | 14. `read_file` (package.json) |
| 15 |  | 15. `read_file` (packages/excalidraw/components/ImageExportDialog.tsx) |

### `exp1_discover_caddy` (`caddy` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (rg -n "^func [A-Z][a-zA-Z0-9_]*\(" modules/caddyhttp/ modules/caddytls/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (git grep -n "^func [A-Z][a-zA-Z0-9_]*(" modules/caddyhttp/ modules/caddytls/) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (git grep -n "SanitizedPathJoin(" && echo "---" && git grep -n "ExpandRoot(" && echo "--...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (git grep -n "ExpandRoot") | 4. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 5 | 5. `read_file` (modules/caddyhttp/caddyhttp.go) | 5. `setu:inspect_symbol` (direction=incoming, include_code=false) |
| 6 | 6. `read_file` (modules/caddyhttp/fileserver/matcher.go) | 6. `read_file` (modules/caddyhttp/caddyhttp.go) |
| 7 | 7. `read_file` (modules/caddyhttp/fileserver/staticfiles.go) | 7. `setu:search` (ExpandRoot) |
| 8 | 8. `read_file` (modules/caddyhttp/reverseproxy/fastcgi/fastcgi.go) | 8. `run_command` (git grep -n ExpandRoot) |
| 9 | 9. `read_file` (modules/caddyhttp/templates/templates.go) | 9. `read_file` (modules/caddyhttp/fileserver/matcher.go) |
| 10 | 10. `read_file` (modules/caddyhttp/vars.go) | 10. `read_file` (modules/caddyhttp/fileserver/staticfiles.go) |
| 11 | 11. `read_file` (modules/caddyhttp/fileserver/staticfiles.go) | 11. `read_file` (modules/caddyhttp/reverseproxy/fastcgi/fastcgi.go) |
| 12 | 12. `read_file` (modules/caddyhttp/reverseproxy/fastcgi/fastcgi.go) | 12. `read_file` (modules/caddyhttp/templates/templates.go) |
| 13 |  | 13. `read_file` (modules/caddyhttp/vars.go) |
| 14 |  | 14. `read_file` (modules/caddyhttp/fileserver/staticfiles.go) |
| 15 |  | 15. `read_file` (modules/caddyhttp/reverseproxy/fastcgi/fastcgi.go) |

### `exp1_discover_jq` (`jq` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (ls src/ tests/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `read_file` (src/locfile.h) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (src/linker.h) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (src/bytecode.h) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `run_command` (git grep -n '\blocfile_init\b' ; echo "---" ; git grep -n '\blocfile_locate\b' ; echo "...) | 5. `setu:inspect_symbol` (direction=incoming, include_code=false) |
| 6 | 6. `read_file` (src/locfile.c) | 6. `setu:inspect_symbol` (include_code=true, queries=["locfile_init","jq_report_error"]) |
| 7 | 7. `read_file` (src/builtin.c) | 7. `setu:search` (include_code=true, include_tests=true) |
| 8 | 8. `read_file` (src/execute.c) | 8. `read_file` (src/locfile.c) |
| 9 | 9. `read_file` (src/linker.c) | 9. `read_file` (src/builtin.c) |
| 10 | 10. `read_file` (src/linker.c) | 10. `read_file` (src/execute.c) |
| 11 | 11. `read_file` (Makefile.am) | 11. `read_file` (src/linker.c) |
| 12 | 12. `read_file` (Makefile.am) | 12. `run_command` (ls -1 tests/) |
| 13 |  | 13. `setu:search` (TESTS) |
| 14 |  | 14. `read_file` (Makefile.am) |

## Honest Observations

- **exp1_discover_setu**: Arm B reduced total tokens (36766 vs 42570, -13.6%) with 2 Setu call(s).
- **exp1_discover_ripgrep**: Arm B reduced total tokens (37482 vs 50222, -25.4%) with 6 Setu call(s).
- **exp1_discover_fastapi**: Arm B used MORE tokens than Arm A (63476 vs 56952, +11.5%); MCP schema/routing overhead or extra turns outweighed savings.
- **exp1_discover_excalidraw**: Arm B reduced total tokens (43136 vs 44968, -4.1%) with 4 Setu call(s).
- **exp1_discover_caddy**: Arm B used MORE tokens than Arm A (36929 vs 35791, +3.2%); MCP schema/routing overhead or extra turns outweighed savings.
- **exp1_discover_jq**: Arm B used MORE tokens than Arm A (39779 vs 36618, +8.6%); MCP schema/routing overhead or extra turns outweighed savings.
