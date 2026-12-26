# Tier 2 Live Agent A/B Benchmark Report

- Harness: `agy`
- Model: `cli-default`
- Binary: `/home/penguin/setu/target/release/setu`
- Per-arm timeout: `300s`
- Timestamp (UTC): `2026-12-26T15:46:25Z`

## Init-Time Calibration Baselines

| Repo | `arm_a_init_s` | `arm_b_prewarm_s` | `arm_b_init_s` |
| --- | ---: | ---: | ---: |
| `caddy` | 9.46 | 2.21 | 9.61 |
| `excalidraw` | 10.06 | 10.23 | 9.00 |
| `fastapi` | 8.95 | 10.37 | 8.55 |
| `jq` | 9.15 | 0.35 | 10.86 |
| `ripgrep` | 9.20 | 0.91 | 9.15 |
| `setu` | 10.56 | 0.31 | 10.41 |

## Side-by-Side Summary (Arm A Baseline vs Arm B + Setu)

| Task | Category | Arm | Acc | Tokens | Delta % | Tools | Setu Calls | Raw s | Net Task s | Turns | Files Read | Input | Output | Thinking | Cache Read |
| --- | --- | --- | :---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `exp1_discover_setu` | `deep_discovery` | A (Base) | PASS | 41396 | - | 13 | 0 | 50.88 | 40.32 | 1 | 6 | 38087 | 3309 | 1621 | 137559 |
| `exp1_discover_setu` | `deep_discovery` | B (+Setu) | PASS | 33564 | -18.9% | 15 | 6 | 39.66 | 29.25 | 1 | 9 | 29892 | 3672 | 2080 | 96273 |
| `exp1_discover_ripgrep` | `deep_discovery` | A (Base) | PASS | 41196 | - | 11 | 0 | 53.22 | 44.02 | 1 | 4 | 37287 | 3909 | 2356 | 136993 |
| `exp1_discover_ripgrep` | `deep_discovery` | B (+Setu) | PASS | 38281 | -7.1% | 17 | 8 | 43.75 | 34.60 | 1 | 8 | 34947 | 3334 | 1502 | 115347 |
| `exp1_discover_fastapi` | `deep_discovery` | A (Base) | PASS | 38296 | - | 14 | 0 | 48.76 | 39.81 | 1 | 7 | 33372 | 4924 | 2175 | 118114 |
| `exp1_discover_fastapi` | `deep_discovery` | B (+Setu) | PASS | 54397 | +42.0% | 32 | 19 | 76.58 | 68.03 | 1 | 10 | 48157 | 6240 | 2837 | 238019 |
| `exp1_discover_excalidraw` | `deep_discovery` | A (Base) | PASS | 54873 | - | 23 | 0 | 70.22 | 60.16 | 1 | 9 | 49488 | 5385 | 2667 | 215515 |
| `exp1_discover_excalidraw` | `deep_discovery` | B (+Setu) | PASS | 53449 | -2.6% | 24 | 8 | 62.16 | 53.16 | 1 | 9 | 48322 | 5127 | 2221 | 245490 |
| `exp1_discover_caddy` | `deep_discovery` | A (Base) | PASS | 36021 | - | 11 | 0 | 49.69 | 40.23 | 1 | 6 | 31699 | 4322 | 2169 | 98941 |
| `exp1_discover_caddy` | `deep_discovery` | B (+Setu) | PASS | 48400 | +34.4% | 19 | 7 | 51.91 | 42.30 | 1 | 9 | 43721 | 4679 | 2202 | 202559 |
| `exp1_discover_jq` | `deep_discovery` | A (Base) | PASS | 36509 | - | 11 | 0 | 42.29 | 33.14 | 1 | 6 | 32406 | 4103 | 2608 | 106226 |
| `exp1_discover_jq` | `deep_discovery` | B (+Setu) | PASS | 45918 | +25.8% | 21 | 6 | 50.58 | 39.72 | 1 | 8 | 41338 | 4580 | 2319 | 182851 |
| **TOTAL** | all | A (Base) | 6/6 | **248291** | - | 83 | 0 | 315.06 | 257.68 | 6 | 38 | - | - | - | - |
| **TOTAL** | all | B (+Setu) | 6/6 | **274009** | **+10.4%** | 128 | 54 | 324.64 | 267.06 | 6 | 53 | - | - | - | - |

## Discovery Contract Summary

| Task | Repo | Arm | Contract | Target Symbol | Verified/Reported Callers | Distinct Prod Files | Schema Reads | Notes |
| --- | --- | --- | :---: | --- | ---: | ---: | ---: | --- |
| `exp1_discover_setu` | `setu` | A (Base) | PASS | `extract_signature` | 5/5 | 5 | 0 | ok |
| `exp1_discover_setu` | `setu` | B (+Setu) | PASS | `extract_signature` | 5/5 | 5 | 3 | ok |
| `exp1_discover_ripgrep` | `ripgrep` | A (Base) | PASS | `find_iter_at_in_context` | 3/3 | 3 | 0 | ok |
| `exp1_discover_ripgrep` | `ripgrep` | B (+Setu) | PASS | `PrinterPath::new` | 3/3 | 3 | 3 | ok |
| `exp1_discover_fastapi` | `fastapi` | A (Base) | PASS | `is_body_allowed_for_status_code` | 5/5 | 3 | 0 | ok |
| `exp1_discover_fastapi` | `fastapi` | B (+Setu) | PASS | `is_body_allowed_for_status_code` | 5/5 | 3 | 3 | ok |
| `exp1_discover_excalidraw` | `excalidraw` | A (Base) | PASS | `handleBindTextResize` | 5/5 | 4 | 0 | ok |
| `exp1_discover_excalidraw` | `excalidraw` | B (+Setu) | PASS | `getElementLineSegments` | 6/6 | 4 | 3 | ok |
| `exp1_discover_caddy` | `caddy` | A (Base) | PASS | `ParseSegmentAsSubroute` | 6/6 | 5 | 0 | ok |
| `exp1_discover_caddy` | `caddy` | B (+Setu) | PASS | `ExpandRoot` | 5/5 | 5 | 3 | ok |
| `exp1_discover_jq` | `jq` | A (Base) | PASS | `locfile_init` | 4/4 | 3 | 0 | ok |
| `exp1_discover_jq` | `jq` | B (+Setu) | PASS | `locfile_init` | 4/4 | 3 | 3 | ok |

## Side-by-Side Tool Traces

### `exp1_discover_setu` (`setu` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (find src tests -type f 2>/dev/null \| sort) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (grep -rn 'pub(crate) fn ' src/io src/index src/graph src/search src/store src/lsp src/e...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (for sym in extract_signature detect_language read_source_file tokenize_identifier token...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (echo "=== extract_signature ==="; grep -rn '\bextract_signature\b' src/; echo "=== read...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `read_file` (src/extract/common.rs) | 5. `setu:inspect_symbol` (push_anchor (src/extract/common.rs)) |
| 6 | 6. `read_file` (src/extract/rust.rs) | 6. `setu:inspect_symbol` (extract_signature (src/extract/common.rs)) |
| 7 | 7. `read_file` (src/extract/go.rs) | 7. `setu:inspect_symbol` (path_is_test (src/extract/common.rs)) |
| 8 | 8. `read_file` (src/extract/c_cpp.rs) | 8. `setu:inspect_symbol` (clean_anchor_text (src/extract/common.rs)) |
| 9 | 9. `read_file` (src/extract/python.rs) | 9. `read_file` (src/extract/common.rs) |
| 10 | 10. `read_file` (src/extract/js_ts.rs) | 10. `read_file` (src/extract/c_cpp.rs) |
| 11 | 11. `read_file` (src/extract/common.rs) | 11. `read_file` (src/extract/go.rs) |
| 12 | 12. `run_command` (grep -rn 'extract_signature' src/ tests/) | 12. `read_file` (src/extract/js_ts.rs) |
| 13 | 13. `run_command` (grep -rn 'mod tests' src/extract/common.rs src/extract/rust.rs src/extract/go.rs src/ex...) | 13. `read_file` (src/extract/python.rs) |
| 14 |  | 14. `read_file` (src/extract/rust.rs) |
| 15 |  | 15. `setu:search` (extract_signature) |

### `exp1_discover_ripgrep` (`ripgrep` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (ls crates/ && ls crates/core/ && ls crates/searcher/src/ && ls crates/printer/src/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (rg -n "pub(\(crate\))? fn " crates/core/ crates/printer/src/ crates/searcher/src/ \| hea...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (git grep -n -E 'pub(\(crate\))? fn ' crates/core/search.rs crates/core/haystack.rs crat...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (git grep -n 'from_sink_match' crates/ && echo '---' && git grep -n 'trim_line_terminato...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `read_file` (crates/printer/src/util.rs) | 5. `setu:inspect_symbol` (PrinterPath (crates/printer/src/util.rs)) |
| 6 | 6. `read_file` (crates/printer/src/json.rs) | 6. `setu:inspect_symbol` (Sunk (crates/printer/src/util.rs)) |
| 7 | 7. `read_file` (crates/printer/src/standard.rs) | 7. `setu:inspect_symbol` (Replacer (crates/printer/src/util.rs)) |
| 8 | 8. `read_file` (crates/printer/src/summary.rs) | 8. `setu:inspect_symbol` (new (crates/printer/src/util.rs)) |
| 9 | 9. `run_command` (git grep -n -E '^impl.*Sink' crates/printer/src/json.rs crates/printer/src/standard.rs ...) | 9. `read_file` (crates/printer/src/util.rs) |
| 10 | 10. `run_command` (git grep -n 'find_iter_at_in_context') | 10. `read_file` (crates/printer/src/util.rs) |
| 11 | 11. `run_command` (git grep -n '#\[test\]' crates/printer/ && echo '---' && git grep -n 'name = ' crates/p...) | 11. `setu:search` (PrinterPath) |
| 12 |  | 12. `read_file` (crates/printer/src/path.rs) |
| 13 |  | 13. `read_file` (crates/printer/src/standard.rs) |
| 14 |  | 14. `read_file` (crates/printer/src/summary.rs) |
| 15 |  | 15. `read_file` (crates/printer/Cargo.toml) |
| 16 |  | 16. `setu:search` (escape_path) |
| 17 |  | 17. `setu:search` (mod tests) |

### `exp1_discover_fastapi` (`fastapi` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (find fastapi -name '*.py' \| sort) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (python3 -c ' import ast, pathlib, collections files = sorted(pathlib.Path("fastapi").rg...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 3 | 3. `read_file` (fastapi/utils.py) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 4 | 4. `run_command` (python3 -c ' import ast, pathlib targets = ["is_body_allowed_for_status_code", "_get_oa...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `run_command` (git grep -n "is_body_allowed_for_status_code") | 5. `setu:inspect_symbol` (create_model_field (fastapi/utils.py)) |
| 6 | 6. `read_file` (fastapi/exception_handlers.py) | 6. `setu:inspect_symbol` (get_value_or_default (fastapi/utils.py)) |
| 7 | 7. `read_file` (fastapi/openapi/utils.py) | 7. `setu:inspect_symbol` (get_authorization_scheme_param (fastapi/security/utils.py)) |
| 8 | 8. `read_file` (fastapi/routing.py) | 8. `setu:inspect_symbol` (get_dependant (fastapi/dependencies/utils.py)) |
| 9 | 9. `read_file` (fastapi/routing.py) | 9. `setu:inspect_symbol` (deep_dict_update (fastapi/utils.py)) |
| 10 | 10. `run_command` (ls tests/ \| grep -iE 'status\|http_exception\|body\|response' \| sort) | 10. `setu:inspect_symbol` (get_path_param_names (fastapi/utils.py)) |
| 11 | 11. `read_file` (tests/test_response_code_no_body.py) | 11. `setu:inspect_symbol` (RequestValidationError (fastapi/exceptions.py)) |
| 12 | 12. `run_command` (git grep -l "must not have a response body" tests/ ; git grep -l "HTTPException.*204\\|H...) | 12. `setu:inspect_symbol` (FastAPIError (fastapi/exceptions.py)) |
| 13 | 13. `read_file` (tests/test_response_set_response_code_empty.py) | 13. `setu:inspect_symbol` (HTTPException (fastapi/exceptions.py)) |
| 14 | 14. `read_file` (tests/test_starlette_exception.py) | 14. `setu:get_repo_map` (include_tests=false, max_tokens=1000) |
| 15 |  | 15. `setu:get_repo_map` (include_tests=false, max_tokens=1000) |
| 16 |  | 16. `setu:inspect_symbol` (lenient_issubclass (fastapi/_compat/shared.py)) |
| 17 |  | 17. `setu:inspect_symbol` (is_scalar_field (fastapi/_compat/v2.py)) |
| 18 |  | 18. `setu:inspect_symbol` (get_cached_model_fields (fastapi/_compat/v2.py)) |
| 19 |  | 19. `setu:inspect_symbol` (get_missing_field_error (fastapi/_compat/v2.py)) |
| 20 |  | 20. `setu:inspect_symbol` (is_body_allowed_for_status_code (fastapi/utils.py)) |
| 21 |  | ... (+12 more) |

### `exp1_discover_excalidraw` (`excalidraw` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (git ls-files packages/element/src packages/excalidraw/data packages/excalidraw/scene \| ...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (grep -rn "export const \\|export function " packages/element/src/stickyNote.ts packages/...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (for sym in cropElement uncropElementSides getUncroppedImageElement alignElements distri...) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `run_command` (echo "=== updateStickyNoteLayout ==="; grep -rn "\bupdateStickyNoteLayout\b" packages/ ...) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 5 | 5. `read_file` (packages/element/src/stickyNote.ts) | 5. `read_file` (package.json) |
| 6 | 6. `read_file` (packages/excalidraw/components/Stats/MultiDimension.tsx) | 6. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 7 | 7. `read_file` (packages/excalidraw/actions/actionBoundText.tsx) | 7. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 8 | 8. `read_file` (packages/element/src/resizeElements.ts) | 8. `setu:inspect_symbol` (getElementVisibleBounds (packages/element/src/bounds.ts)) |
| 9 | 9. `read_file` (packages/element/src/resizeElements.ts) | 9. `setu:inspect_symbol` (getResizedElementAbsoluteCoords (packages/element/src/bounds.ts)) |
| 10 | 10. `read_file` (packages/element/src/textElement.ts) | 10. `setu:inspect_symbol` (unbindBindingElement (packages/element/src/binding.ts)) |
| 11 | 11. `read_file` (packages/element/src/textElement.ts) | 11. `setu:inspect_symbol` (getElementLineSegments (packages/element/src/bounds.ts)) |
| 12 | 12. `run_command` (for sym in handleBindTextResize redrawTextBoundingBox getStickyNoteLayout getStickyNote...) | 12. `setu:search` (include_tests=true, limit=50) |
| 13 | 13. `run_command` (grep -rn "\bhandleBindTextResize\b" packages/ excalidraw-app/ --include="*.ts" --includ...) | 13. `run_command` (rg -n "getResizedElementAbsoluteCoords\b" --glob '!node_modules' --glob '!dist' ; echo ...) |
| 14 | 14. `run_command` (git grep -n '\bhandleBindTextResize\b') | 14. `run_command` (git grep -n -w "getResizedElementAbsoluteCoords" ; echo "---" ; git grep -n -w "unbindB...) |
| 15 | 15. `read_file` (packages/excalidraw/components/Stats/MultiDimension.tsx) | 15. `read_file` (packages/element/src/bounds.ts) |
| 16 | 16. `read_file` (packages/element/src/binding.ts) | 16. `read_file` (packages/element/src/bucketFill.ts) |
| 17 | 17. `read_file` (packages/element/src/linearElementEditor.ts) | 17. `read_file` (packages/element/src/bucketFill.ts) |
| 18 | 18. `read_file` (packages/element/src/resizeElements.ts) | 18. `read_file` (packages/element/src/frame.ts) |
| 19 | 19. `read_file` (packages/element/src/resizeElements.ts) | 19. `read_file` (packages/excalidraw/eraser/index.ts) |
| 20 | 20. `read_file` (packages/excalidraw/tests/element/linearElementEditor.test.tsx) | 20. `read_file` (packages/excalidraw/lasso/index.ts) |
| 21 | ... (+3 more) | ... (+4 more) |

### `exp1_discover_caddy` (`caddy` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (git grep -n "^func [A-Z][A-Za-z0-9_]*(" modules/caddyhttp/ caddyconfig/httpcaddyfile/ m...) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (git grep -n "\bParseAddress\b\\|\bParseSegmentAsSubroute\b\\|\bNewShorthandReplacer\b") | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `read_file` (caddyconfig/httpcaddyfile/directives.go) | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (caddyconfig/httpcaddyfile/builtins.go) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 5 | 5. `read_file` (caddyconfig/httpcaddyfile/httptype.go) | 5. `setu:get_repo_map` (include_tests=false, max_tokens=1500) |
| 6 | 6. `read_file` (modules/caddyhttp/intercept/intercept.go) | 6. `setu:inspect_symbol` (SanitizedPathJoin (modules/caddyhttp/caddyhttp.go)) |
| 7 | 7. `read_file` (modules/caddyhttp/reverseproxy/caddyfile.go) | 7. `setu:inspect_symbol` (ExpandRoot (modules/caddyhttp/caddyhttp.go)) |
| 8 | 8. `read_file` (modules/caddyhttp/rewrite/caddyfile.go) | 8. `setu:inspect_symbol` (CleanPath (modules/caddyhttp/caddyhttp.go)) |
| 9 | 9. `run_command` (git grep -n "^func " caddyconfig/httpcaddyfile/httptype.go \| awk -F: '$1 < 527' \| tail ...) | 9. `setu:inspect_symbol` (StatusCodeMatches (modules/caddyhttp/caddyhttp.go)) |
| 10 | 10. `run_command` (git grep -l "handle_errors\\|handle_path\\|handle_response\\|named_route\\|ParseSegmentAsSu...) | 10. `setu:search` (include_code=true, include_tests=false) |
| 11 | 11. `run_command` (git grep -n "^func " caddyconfig/httpcaddyfile/httptype.go \| awk -F: '$2 < 527' \| tail ...) | 11. `run_command` (rg -n '\b(SanitizedPathJoin\|ExpandRoot\|CleanPath\|StatusCodeMatches)\b') |
| 12 |  | 12. `run_command` (git grep -n -E '\b(SanitizedPathJoin\|ExpandRoot\|CleanPath\|StatusCodeMatches)\b') |
| 13 |  | 13. `read_file` (modules/caddyhttp/caddyhttp.go) |
| 14 |  | 14. `read_file` (modules/caddyhttp/fileserver/matcher.go) |
| 15 |  | 15. `read_file` (modules/caddyhttp/fileserver/staticfiles.go) |
| 16 |  | 16. `read_file` (modules/caddyhttp/reverseproxy/fastcgi/fastcgi.go) |
| 17 |  | 17. `read_file` (modules/caddyhttp/templates/templates.go) |
| 18 |  | 18. `read_file` (modules/caddyhttp/vars.go) |
| 19 |  | 19. `run_command` (ls modules/caddyhttp/caddyhttp_test.go modules/caddyhttp/vars_test.go modules/caddyhttp...) |

### `exp1_discover_jq` (`jq` · `deep_discovery`)

| Step | Arm A (Baseline) | Arm B (+ Setu) |
| ---: | --- | --- |
| 1 | 1. `run_command` (ls src/ tests/) | 1. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/get_repo_map.json) |
| 2 | 2. `run_command` (git grep -n -E '\b(locfile_locate\|locfile_init\|jv_load_file\|jq_compile_args\|jv_parse_si...) | 2. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/search.json) |
| 3 | 3. `run_command` (git grep -n -E '\b(locfile_init\|jv_dump_string)\b') | 3. `read_file` (/home/penguin/.gemini/antigravity-cli/mcp/setu/inspect_symbol.json) |
| 4 | 4. `read_file` (src/locfile.h) | 4. `setu:get_repo_map` (include_tests=false, max_tokens=2000) |
| 5 | 5. `read_file` (src/locfile.c) | 5. `setu:inspect_symbol` (locfile_init (src/locfile.c)) |
| 6 | 6. `read_file` (src/builtin.c) | 6. `setu:inspect_symbol` (locfile_locate (src/locfile.c)) |
| 7 | 7. `read_file` (src/execute.c) | 7. `setu:inspect_symbol` (jq_format_error) |
| 8 | 8. `read_file` (src/linker.c) | 8. `setu:inspect_symbol` (jq_report_error) |
| 9 | 9. `read_file` (src/linker.c) | 9. `setu:search` (include_code=true, include_tests=false) |
| 10 | 10. `read_file` (Makefile.am) | 10. `run_command` (git grep -n -w -E "locfile_init\|locfile_locate\|jq_report_error\|jq_compile_args\|expand_p...) |
| 11 | 11. `read_file` (Makefile.am) | 11. `run_command` (git grep -n -w locfile_init) |
| 12 |  | 12. `read_file` (src/locfile.c) |
| 13 |  | 13. `read_file` (src/builtin.c) |
| 14 |  | 14. `read_file` (src/execute.c) |
| 15 |  | 15. `read_file` (src/linker.c) |
| 16 |  | 16. `read_file` (src/linker.c) |
| 17 |  | 17. `run_command` (ls tests/) |
| 18 |  | 18. `read_file` (src/linker.c) |
| 19 |  | 19. `read_file` (src/locfile.h) |
| 20 |  | 20. `run_command` (git grep -n "TESTS" Makefile.am) |
| 21 |  | ... (+1 more) |

## Honest Observations

- **exp1_discover_setu**: Arm B reduced total tokens (33564 vs 41396, -18.9%) with 6 Setu call(s).
- **exp1_discover_ripgrep**: Arm B reduced total tokens (38281 vs 41196, -7.1%) with 8 Setu call(s).
- **exp1_discover_fastapi**: Arm B used MORE tokens than Arm A (54397 vs 38296, +42.0%); MCP schema/routing overhead or extra turns outweighed savings.
- **exp1_discover_excalidraw**: Arm B reduced total tokens (53449 vs 54873, -2.6%) with 8 Setu call(s).
- **exp1_discover_caddy**: Arm B used MORE tokens than Arm A (48400 vs 36021, +34.4%); MCP schema/routing overhead or extra turns outweighed savings.
- **exp1_discover_jq**: Arm B used MORE tokens than Arm A (45918 vs 36509, +25.8%); MCP schema/routing overhead or extra turns outweighed savings.
