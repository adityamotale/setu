//! Zero-crate extractors for Shell scripts, Protocol Buffers, and Makefiles.
//!
//! Shell and Makefile `ConfigEnv` anchors record **variable keys only**, never values.

use crate::error::Result;
use crate::extract::common::{path_is_test, push_anchor, strip_quotes};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawSymbol, SymbolKind};

pub(crate) struct ShellExtractor;
pub(crate) struct ProtoExtractor;
pub(crate) struct MakefileExtractor;

impl LanguageExtractor for ShellExtractor {
    fn language(&self) -> Language {
        Language::Shell
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["sh", "bash", "zsh"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let mut symbols = Vec::new();
        let mut anchors = Vec::new();
        let mut imports = Vec::new();
        let file_is_test = path_is_test(path);

        let lines: Vec<&str> = text.lines().collect();
        let mut open_fn: Option<usize> = None;
        let mut brace_depth = 0i32;

        for (idx, raw_line) in lines.iter().enumerate() {
            let line_no = idx as u32;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            if let Some(rest) = trimmed
                .strip_prefix("source ")
                .or_else(|| trimmed.strip_prefix(". "))
            {
                let imp = strip_quotes(rest.split('#').next().unwrap_or(rest));
                if !imp.is_empty() {
                    imports.push(imp.to_string());
                }
            }

            if let Some(rest) = trimmed.strip_prefix("export ")
                && let Some((k, _)) = rest.split_once('=')
            {
                let key = k.trim();
                if is_env_key(key) {
                    push_anchor(&mut anchors, open_fn, AnchorScope::ConfigEnv, key, line_no);
                }
            }

            for key in find_shell_var_refs(trimmed) {
                push_anchor(&mut anchors, open_fn, AnchorScope::ConfigEnv, key, line_no);
            }

            if open_fn.is_none()
                && let Some(fn_name) = parse_shell_fn_name(trimmed)
            {
                let sym_idx = symbols.len();
                symbols.push(RawSymbol {
                    name: fn_name.to_string(),
                    qualified_name: fn_name.to_string(),
                    kind: SymbolKind::Function,
                    start_line: line_no,
                    end_line: line_no,
                    start_byte: 0,
                    end_byte: 0,
                    signature: trimmed.trim_end_matches('{').trim().to_string(),
                    docstring: String::new(),
                    is_test: file_is_test,
                    is_public: true,
                });
                open_fn = Some(sym_idx);
                brace_depth = 0;
            }

            if let Some(sym_idx) = open_fn {
                for b in trimmed.bytes() {
                    if b == b'{' {
                        brace_depth += 1;
                    } else if b == b'}' {
                        brace_depth -= 1;
                    }
                }
                if brace_depth <= 0 && trimmed.contains('}') {
                    symbols[sym_idx].end_line = line_no;
                    open_fn = None;
                    brace_depth = 0;
                }
            }
        }

        Ok(ExtractedFile {
            symbols,
            anchors,
            imports,
        })
    }
}

fn parse_shell_fn_name(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("function ") {
        let rest = rest.trim_start();
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .unwrap_or(rest.len());
        let name = &rest[..end];
        if !name.is_empty() && rest.contains('{') {
            return Some(name);
        }
        return None;
    }
    if let Some(pos) = trimmed.find("()") {
        let name = trimmed[..pos].trim();
        let after = trimmed[pos + 2..].trim_start();
        if !name.is_empty()
            && after.starts_with('{')
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Some(name);
        }
    }
    None
}

fn find_shell_var_refs(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(pos) = rest.find("${") {
        let after = &rest[pos + 2..];
        let end = after
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        let key = &after[..end];
        if is_env_key(key) {
            out.push(key);
        }
        rest = &after[end..];
    }
    out
}

fn is_env_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl LanguageExtractor for ProtoExtractor {
    fn language(&self) -> Language {
        Language::Proto
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["proto"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let mut symbols = Vec::new();
        let mut imports = Vec::new();
        let file_is_test = path_is_test(path);

        let cleaned = strip_c_comments(text);
        let mut scope_stack: Vec<(Option<String>, Option<usize>)> = Vec::new();

        for (idx, raw_line) in cleaned.lines().enumerate() {
            let line_no = idx as u32;
            let trimmed = raw_line.trim();

            if let Some(rest) = trimmed.strip_prefix("import ") {
                let imp_raw = rest
                    .trim_start_matches("public ")
                    .trim_start_matches("weak ")
                    .trim()
                    .trim_end_matches(';');
                let imp = strip_quotes(imp_raw);
                if !imp.is_empty() {
                    imports.push(imp.to_string());
                }
            }

            if let Some(name) = parse_proto_decl(trimmed, "message ") {
                let sym_idx = symbols.len();
                let qual = qualify_dot(&scope_stack, name);
                symbols.push(make_proto_sym(
                    name,
                    qual.clone(),
                    SymbolKind::Struct,
                    line_no,
                    trimmed,
                    file_is_test,
                ));
                if trimmed.contains('{') && !trimmed.contains('}') {
                    scope_stack.push((Some(qual), Some(sym_idx)));
                }
                continue;
            }
            if let Some(name) = parse_proto_decl(trimmed, "service ") {
                let sym_idx = symbols.len();
                let qual = qualify_dot(&scope_stack, name);
                symbols.push(make_proto_sym(
                    name,
                    qual.clone(),
                    SymbolKind::Interface,
                    line_no,
                    trimmed,
                    file_is_test,
                ));
                if trimmed.contains('{') && !trimmed.contains('}') {
                    scope_stack.push((Some(qual), Some(sym_idx)));
                }
                continue;
            }
            if let Some(name) = parse_proto_decl(trimmed, "enum ") {
                let sym_idx = symbols.len();
                let qual = qualify_dot(&scope_stack, name);
                symbols.push(make_proto_sym(
                    name,
                    qual.clone(),
                    SymbolKind::Enum,
                    line_no,
                    trimmed,
                    file_is_test,
                ));
                if trimmed.contains('{') && !trimmed.contains('}') {
                    scope_stack.push((Some(qual), Some(sym_idx)));
                }
                continue;
            }
            if let Some(name) = parse_proto_decl(trimmed, "rpc ") {
                let qual = qualify_dot(&scope_stack, name);
                symbols.push(make_proto_sym(
                    name,
                    qual,
                    SymbolKind::Method,
                    line_no,
                    trimmed,
                    file_is_test,
                ));
                continue;
            }

            for b in trimmed.bytes() {
                if b == b'{' {
                    scope_stack.push((None, None));
                } else if b == b'}'
                    && let Some((_, Some(sym_idx))) = scope_stack.pop()
                {
                    symbols[sym_idx].end_line = line_no;
                }
            }
        }

        Ok(ExtractedFile {
            symbols,
            anchors: Vec::new(),
            imports,
        })
    }
}

fn strip_c_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            let ch = src[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn parse_proto_decl<'a>(trimmed: &'a str, kw: &str) -> Option<&'a str> {
    let rest = trimmed.strip_prefix(kw)?.trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    (end > 0).then_some(&rest[..end])
}

fn qualify_dot(stack: &[(Option<String>, Option<usize>)], name: &str) -> String {
    match stack.iter().rev().find_map(|(s, _)| s.as_deref()) {
        Some(parent) => format!("{parent}.{name}"),
        None => name.to_string(),
    }
}

fn make_proto_sym(
    name: &str,
    qualified_name: String,
    kind: SymbolKind,
    line_no: u32,
    sig: &str,
    is_test: bool,
) -> RawSymbol {
    RawSymbol {
        name: name.to_string(),
        qualified_name,
        kind,
        start_line: line_no,
        end_line: line_no,
        start_byte: 0,
        end_byte: 0,
        signature: sig.trim_end_matches('{').trim().to_string(),
        docstring: String::new(),
        is_test,
        is_public: true,
    }
}

impl LanguageExtractor for MakefileExtractor {
    fn language(&self) -> Language {
        Language::Makefile
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["mk"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let mut symbols = Vec::new();
        let mut anchors = Vec::new();
        let mut imports = Vec::new();
        let file_is_test = path_is_test(path);

        let lines: Vec<&str> = text.lines().collect();
        let mut idx = 0usize;
        while idx < lines.len() {
            let line_no = idx as u32;
            let raw_line = lines[idx];
            idx += 1;
            // Skip recipe lines and blank/comment lines
            if raw_line.starts_with('\t') {
                continue;
            }
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            if let Some(rest) = trimmed
                .strip_prefix("include ")
                .or_else(|| trimmed.strip_prefix("-include "))
            {
                for part in rest.split_whitespace() {
                    imports.push(part.to_string());
                }
                continue;
            }

            // Variable assignment: VAR := / VAR ?= / VAR += / VAR =
            if let Some(key) = parse_makefile_var(trimmed) {
                let mut end_line = line_no;
                let mut continues = trimmed.ends_with('\\');
                while continues && idx < lines.len() {
                    let cont = lines[idx].trim_end();
                    end_line = idx as u32;
                    continues = cont.ends_with('\\');
                    idx += 1;
                }
                push_anchor(&mut anchors, None, AnchorScope::ConfigEnv, key, line_no);
                symbols.push(RawSymbol {
                    name: key.to_string(),
                    qualified_name: key.to_string(),
                    kind: SymbolKind::Const,
                    start_line: line_no,
                    end_line,
                    start_byte: 0,
                    end_byte: 0,
                    signature: trimmed.trim_end_matches('\\').trim().to_string(),
                    docstring: String::new(),
                    is_test: file_is_test,
                    is_public: true,
                });
                continue;
            }

            // Target line: target: deps
            if let Some(target) = parse_makefile_target(trimmed)
                && target != ".PHONY"
                && !target.starts_with('.')
            {
                symbols.push(RawSymbol {
                    name: target.to_string(),
                    qualified_name: target.to_string(),
                    kind: SymbolKind::Function,
                    start_line: line_no,
                    end_line: line_no,
                    start_byte: 0,
                    end_byte: 0,
                    signature: trimmed.to_string(),
                    docstring: String::new(),
                    is_test: file_is_test,
                    is_public: true,
                });
            }
        }

        Ok(ExtractedFile {
            symbols,
            anchors,
            imports,
        })
    }
}

fn parse_makefile_var(trimmed: &str) -> Option<&str> {
    let eq_pos = trimmed.find('=')?;
    let before = trimmed[..eq_pos].trim_end();
    let before = before
        .strip_suffix(':')
        .or_else(|| before.strip_suffix('?'))
        .or_else(|| before.strip_suffix('+'))
        .unwrap_or(before)
        .trim_end();
    is_env_key(before).then_some(before)
}

fn parse_makefile_target(trimmed: &str) -> Option<&str> {
    let colon_pos = trimmed.find(':')?;
    if trimmed.as_bytes().get(colon_pos + 1) == Some(&b'=') {
        return None;
    }
    let name = trimmed[..colon_pos].trim();
    if name.is_empty() || name.contains(' ') {
        return None;
    }
    Some(name)
}

fn empty_file() -> ExtractedFile {
    ExtractedFile {
        symbols: Vec::new(),
        anchors: Vec::new(),
        imports: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{MakefileExtractor, ProtoExtractor, ShellExtractor};
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, SymbolKind};

    #[test]
    fn shell_extracts_functions_imports_and_env_keys_only() {
        let src = r#"#!/usr/bin/env bash
source ./common.sh
export SECRET_KEY=do_not_index

build_app() {
    echo "${APP_ENV}"
}

function deploy {
    echo "ok"
}
"#;
        let out = ShellExtractor
            .extract("scripts/build.sh", src.as_bytes())
            .expect("shell");
        assert_eq!(out.imports, vec!["./common.sh"]);
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "build_app" && s.start_line == 4 && s.end_line == 6)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "deploy" && s.start_line == 8 && s.end_line == 10)
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "SECRET_KEY")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "APP_ENV")
        );
        assert!(!out.anchors.iter().any(|a| a.text.contains("do_not_index")));
    }

    #[test]
    fn proto_extracts_service_rpc_message_enum_and_ignores_comments() {
        let src = r#"
syntax = "proto3";
import "google/protobuf/empty.proto";
// message Ghost {}
/* service FakeService { rpc Skip(Req) returns (Res); } */
message Invoice {
  string id = 1;
}
enum Status {
  UNKNOWN = 0;
}
service BillingService {
  rpc GetInvoice(Invoice) returns (Invoice);
}
"#;
        let out = ProtoExtractor
            .extract("api/billing.proto", src.as_bytes())
            .expect("proto");
        assert_eq!(out.imports, vec!["google/protobuf/empty.proto"]);
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Invoice" && s.kind == SymbolKind::Struct)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Status" && s.kind == SymbolKind::Enum)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "BillingService" && s.kind == SymbolKind::Interface)
        );
        assert!(out.symbols.iter().any(|s| {
            s.name == "GetInvoice"
                && s.kind == SymbolKind::Method
                && s.qualified_name == "BillingService.GetInvoice"
        }));
        assert!(!out.symbols.iter().any(|s| s.name == "Ghost"));
        assert!(!out.symbols.iter().any(|s| s.name == "FakeService"));
    }

    #[test]
    fn makefile_extracts_targets_vars_and_skips_phony_and_recipes() {
        let src = r#"
include common.mk
CC := gcc
PREFIX ?= /usr/local
.PHONY: build test

build:
	echo ignored_recipe:
	$(CC) main.c -o app

test:
	./app --test
"#;
        let out = MakefileExtractor
            .extract("Makefile", src.as_bytes())
            .expect("makefile");
        assert_eq!(out.imports, vec!["common.mk"]);
        assert!(out.symbols.iter().any(|s| s.name == "build"));
        assert!(out.symbols.iter().any(|s| s.name == "test"));
        assert!(!out.symbols.iter().any(|s| s.name == ".PHONY"));
        assert!(
            !out.symbols
                .iter()
                .any(|s| s.name.contains("ignored_recipe"))
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "CC")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "PREFIX")
        );
        assert!(!out.anchors.iter().any(|a| a.text.contains("gcc")));
        assert!(!out.anchors.iter().any(|a| a.text.contains("/usr/local")));
    }

    #[test]
    fn makefile_am_tracks_multiline_var_symbol_span_without_leaking_values() {
        let src = r#"
LIBJQ_SRC = src/builtin.c src/bytecode.c \
        src/jv.c src/jv_alloc.c \
        src/util.c

AM_CFLAGS = -Wall
"#;
        let out = MakefileExtractor
            .extract("Makefile.am", src.as_bytes())
            .expect("makefile.am");
        let sym = out
            .symbols
            .iter()
            .find(|s| s.name == "LIBJQ_SRC")
            .expect("LIBJQ_SRC symbol");
        assert_eq!(sym.kind, SymbolKind::Const);
        assert_eq!(sym.start_line, 1);
        assert_eq!(sym.end_line, 3);
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "LIBJQ_SRC")
        );
        assert!(!out.anchors.iter().any(|a| a.text.contains("src/jv.c")));
    }
}
