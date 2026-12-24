//! Zero-crate Dart & Flutter symbol, import, and anchor extractor.
//!
//! Comment- and string-aware scanner extracting classes, mixins, enums, extensions, typedefs,
//! top-level/class methods, `///` doc comments, imports/exports, and Flutter UI/route/env anchors.

use crate::error::Result;
use crate::extract::common::{path_is_test, push_anchor};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

pub(crate) struct DartExtractor;

impl LanguageExtractor for DartExtractor {
    fn language(&self) -> Language {
        Language::Dart
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["dart"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let text = match std::str::from_utf8(source) {
            Ok(s) => s,
            Err(_) => {
                return Ok(ExtractedFile {
                    symbols: Vec::new(),
                    anchors: Vec::new(),
                    imports: Vec::new(),
                });
            }
        };

        let file_is_test = path_is_test(path);
        let bytes = text.as_bytes();
        let line_starts = compute_line_starts(bytes);

        let mut symbols = Vec::new();
        let mut anchors = Vec::new();
        let mut imports = Vec::new();

        scan_dart(
            text,
            &line_starts,
            file_is_test,
            &mut symbols,
            &mut anchors,
            &mut imports,
        );

        Ok(ExtractedFile {
            symbols,
            anchors,
            imports,
        })
    }
}

fn compute_line_starts(bytes: &[u8]) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    starts
}

fn byte_to_line(starts: &[usize], byte: usize) -> u32 {
    match starts.binary_search(&byte) {
        Ok(i) => i as u32,
        Err(i) => i.saturating_sub(1) as u32,
    }
}

fn scan_dart(
    src: &str,
    line_starts: &[usize],
    file_is_test: bool,
    symbols: &mut Vec<RawSymbol>,
    anchors: &mut Vec<RawAnchor>,
    imports: &mut Vec<String>,
) {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut brace_stack: Vec<(Option<String>, Option<usize>)> = Vec::new();
    let mut doc_lines: Vec<String> = Vec::new();
    let mut stmt_start = 0usize;

    while i < len {
        // Line comment
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let line_end = find_byte(bytes, i, b'\n').unwrap_or(len);
            let comment = &src[i..line_end];
            if let Some(doc) = comment.strip_prefix("///") {
                doc_lines.push(doc.trim().to_string());
            }
            i = (line_end + 1).min(len);
            stmt_start = i;
            continue;
        }
        // Block comment
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i = skip_block_comment(bytes, i + 2);
            continue;
        }
        // String literal
        if is_string_start(bytes, i) {
            let (end, _) = scan_string(src, i);
            i = end;
            continue;
        }
        // Anchor scan on call/named args when outside comments
        if let Some((new_i, scope, val)) = try_match_anchor(src, i) {
            let owner = brace_stack.iter().rev().find_map(|(_, idx)| *idx);
            let line = byte_to_line(line_starts, i);
            push_anchor(anchors, owner, scope, &val, line);
            i = new_i;
            continue;
        }

        if bytes[i] == b';' {
            let stmt = src[stmt_start..i].trim();
            if let Some(imp) = parse_import_export(stmt) {
                imports.push(imp);
            } else if let Some(td_name) = parse_typedef(stmt) {
                let start_line = byte_to_line(line_starts, stmt_start);
                let end_line = byte_to_line(line_starts, i);
                symbols.push(RawSymbol {
                    name: td_name.to_string(),
                    qualified_name: td_name.to_string(),
                    kind: SymbolKind::TypeAlias,
                    start_line,
                    end_line,
                    start_byte: stmt_start as u32,
                    end_byte: (i + 1) as u32,
                    signature: collapse_ws(stmt),
                    docstring: std::mem::take(&mut doc_lines).join("\n"),
                    is_test: file_is_test,
                    is_public: !td_name.starts_with('_'),
                });
            }
            doc_lines.clear();
            i += 1;
            stmt_start = i;
            continue;
        }

        if bytes[i] == b'{' {
            let header = src[stmt_start..i].trim();
            let depth = brace_stack.len();
            let parent_type = brace_stack.iter().rev().find_map(|(t, _)| t.clone());
            let start_line = byte_to_line(line_starts, stmt_start + leading_ws(src, stmt_start, i));

            if let Some((kind, name)) = parse_type_header(header) {
                let idx = symbols.len();
                let qualified = match parent_type {
                    Some(p) => format!("{p}.{name}"),
                    None => name.to_string(),
                };
                symbols.push(RawSymbol {
                    name: name.to_string(),
                    qualified_name: qualified.clone(),
                    kind,
                    start_line,
                    end_line: start_line,
                    start_byte: stmt_start as u32,
                    end_byte: (i + 1) as u32,
                    signature: collapse_ws(header),
                    docstring: std::mem::take(&mut doc_lines).join("\n"),
                    is_test: file_is_test,
                    is_public: !name.starts_with('_'),
                });
                brace_stack.push((Some(qualified), Some(idx)));
            } else if depth <= 1
                && let Some(name) = parse_fn_header(header)
            {
                let idx = symbols.len();
                let (kind, qualified) = match &parent_type {
                    Some(p) if depth == 1 => (SymbolKind::Method, format!("{p}.{name}")),
                    _ => (SymbolKind::Function, name.to_string()),
                };
                symbols.push(RawSymbol {
                    name: name.to_string(),
                    qualified_name: qualified,
                    kind,
                    start_line,
                    end_line: start_line,
                    start_byte: stmt_start as u32,
                    end_byte: (i + 1) as u32,
                    signature: collapse_ws(header),
                    docstring: std::mem::take(&mut doc_lines).join("\n"),
                    is_test: file_is_test,
                    is_public: !name.starts_with('_'),
                });
                brace_stack.push((None, Some(idx)));
            } else {
                doc_lines.clear();
                brace_stack.push((None, None));
            }
            i += 1;
            stmt_start = i;
            continue;
        }

        if bytes[i] == b'}' {
            if let Some((_, Some(idx))) = brace_stack.pop()
                && let Some(sym) = symbols.get_mut(idx)
            {
                sym.end_line = byte_to_line(line_starts, i);
                sym.end_byte = (i + 1) as u32;
            }
            doc_lines.clear();
            i += 1;
            stmt_start = i;
            continue;
        }

        i += 1;
    }
}

fn try_match_anchor(src: &str, i: usize) -> Option<(usize, AnchorScope, String)> {
    let rest = &src[i..];

    // Text('...') or Text("...")
    if let Some(after) = rest.strip_prefix("Text(") {
        let prev_ok = i == 0 || !is_ident_char(src.as_bytes()[i - 1]);
        if prev_ok {
            let ws = after.len() - after.trim_start().len();
            let qpos = i + 5 + ws;
            if qpos < src.len() && is_string_start(src.as_bytes(), qpos) {
                let (end, lit) = scan_string(src, qpos);
                return Some((end, AnchorScope::UiText, lit));
            }
        }
    }

    // Named widget UI args
    for kw in ["labelText:", "hintText:", "tooltip:"] {
        if let Some(after) = rest.strip_prefix(kw) {
            let ws = after.len() - after.trim_start().len();
            let qpos = i + kw.len() + ws;
            if qpos < src.len() && is_string_start(src.as_bytes(), qpos) {
                let (end, lit) = scan_string(src, qpos);
                return Some((end, AnchorScope::UiText, lit));
            }
        }
    }

    // Route path: '/...'
    if let Some(after) = rest.strip_prefix("path:") {
        let prev_ok = i == 0 || !is_ident_char(src.as_bytes()[i - 1]);
        if prev_ok {
            let ws = after.len() - after.trim_start().len();
            let qpos = i + 5 + ws;
            if qpos < src.len() && is_string_start(src.as_bytes(), qpos) {
                let (end, lit) = scan_string(src, qpos);
                if lit.starts_with('/') {
                    return Some((end, AnchorScope::Route, lit));
                }
            }
        }
    }

    // Env keys
    for kw in [
        "String.fromEnvironment(",
        "bool.fromEnvironment(",
        "int.fromEnvironment(",
        "Platform.environment[",
    ] {
        if let Some(after) = rest.strip_prefix(kw) {
            let ws = after.len() - after.trim_start().len();
            let qpos = i + kw.len() + ws;
            if qpos < src.len() && is_string_start(src.as_bytes(), qpos) {
                let (end, lit) = scan_string(src, qpos);
                return Some((end, AnchorScope::ConfigEnv, lit));
            }
        }
    }

    None
}

fn parse_import_export(stmt: &str) -> Option<String> {
    let rest = stmt
        .strip_prefix("import ")
        .or_else(|| stmt.strip_prefix("export "))?;
    let trimmed = rest.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let (_, val) = scan_string(trimmed, 0);
    (!val.is_empty()).then_some(val)
}

fn parse_typedef(stmt: &str) -> Option<&str> {
    let rest = stmt.strip_prefix("typedef ")?.trim_start();
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let len = name.len();
    (len > 0).then_some(&rest[..len])
}

fn parse_type_header(header: &str) -> Option<(SymbolKind, &str)> {
    let h = header.trim();
    let h = h
        .strip_prefix("abstract ")
        .map(str::trim_start)
        .unwrap_or(h);
    let h = h.strip_prefix("base ").map(str::trim_start).unwrap_or(h);
    let h = h.strip_prefix("final ").map(str::trim_start).unwrap_or(h);
    let h = h.strip_prefix("sealed ").map(str::trim_start).unwrap_or(h);

    for (kw, kind) in [
        ("class ", SymbolKind::Class),
        ("mixin ", SymbolKind::Class),
        ("enum ", SymbolKind::Enum),
        ("extension ", SymbolKind::Module),
    ] {
        if let Some(rest) = h.strip_prefix(kw) {
            let trimmed = rest.trim_start();
            let name_len = trimmed
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(trimmed.len());
            if name_len > 0 && &trimmed[..name_len] != "on" {
                return Some((kind, &trimmed[..name_len]));
            }
        }
    }
    None
}

fn parse_fn_header(header: &str) -> Option<&str> {
    let h = header.trim();
    let paren = h.find('(')?;
    let before = h[..paren].trim_end();
    if before.is_empty() {
        return None;
    }
    let name_start = before
        .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let name = &before[name_start..];
    if name.is_empty()
        || matches!(
            name,
            "if" | "for" | "while" | "switch" | "catch" | "return" | "try" | "else"
        )
    {
        return None;
    }
    Some(name)
}

fn is_string_start(bytes: &[u8], i: usize) -> bool {
    matches!(bytes[i], b'\'' | b'"')
        || (bytes[i] == b'r' && i + 1 < bytes.len() && matches!(bytes[i + 1], b'\'' | b'"'))
}

fn scan_string(src: &str, start: usize) -> (usize, String) {
    let bytes = src.as_bytes();
    let mut i = start;
    let is_raw = bytes.get(i) == Some(&b'r');
    if is_raw {
        i += 1;
    }
    let Some(&quote) = bytes.get(i) else {
        return (start + 1, String::new());
    };
    let triple = bytes.get(i..i + 3) == Some(&[quote, quote, quote]);
    let content_start = if triple { i + 3 } else { i + 1 };
    let mut j = content_start;
    while j < bytes.len() {
        if !is_raw && bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if triple {
            if bytes.get(j..j + 3) == Some(&[quote, quote, quote]) {
                return (j + 3, src[content_start..j].to_string());
            }
        } else if bytes[j] == quote {
            return (j + 1, src[content_start..j].to_string());
        }
        j += 1;
    }
    (bytes.len(), src[content_start..].to_string())
}

fn skip_block_comment(bytes: &[u8], mut i: usize) -> usize {
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn find_byte(bytes: &[u8], start: usize, needle: u8) -> Option<usize> {
    bytes[start..]
        .iter()
        .position(|&b| b == needle)
        .map(|p| start + p)
}

fn leading_ws(src: &str, start: usize, end: usize) -> usize {
    let slice = &src[start..end];
    slice.len() - slice.trim_start().len()
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::DartExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, SymbolKind};

    #[test]
    fn extracts_flutter_widget_routes_env_and_private_helper() {
        let src = r#"
import 'package:flutter/material.dart';
export 'src/types.dart';

typedef Callback = void Function();

/// Main billing screen.
class BillingPage extends StatelessWidget {
  // class IgnoredComment {}
  Widget build(BuildContext context) {
    final url = Platform.environment['API_URL'];
    final flag = bool.fromEnvironment('ENABLE_NEW_UI');
    final plain = 'do not index';
    return Column(
      children: [
        Text('Total Revenue'),
        TextField(decoration: InputDecoration(labelText: 'Email')),
        GoRoute(path: '/billing'),
      ],
    );
  }

  void _helper() {}
}
"#;
        let out = DartExtractor
            .extract("lib/billing_page.dart", src.as_bytes())
            .expect("dart extract");

        assert_eq!(
            out.imports,
            vec!["package:flutter/material.dart", "src/types.dart"]
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Callback" && s.kind == SymbolKind::TypeAlias)
        );
        let cls = out
            .symbols
            .iter()
            .find(|s| s.name == "BillingPage")
            .expect("BillingPage");
        assert_eq!(cls.kind, SymbolKind::Class);
        assert!(cls.is_public);
        assert_eq!(cls.docstring, "Main billing screen.");

        let build = out
            .symbols
            .iter()
            .find(|s| s.name == "build")
            .expect("build");
        assert_eq!(build.kind, SymbolKind::Method);
        assert_eq!(build.qualified_name, "BillingPage.build");

        let helper = out
            .symbols
            .iter()
            .find(|s| s.name == "_helper")
            .expect("_helper");
        assert!(!helper.is_public);

        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::UiText && a.text == "Total Revenue")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::UiText && a.text == "Email")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::Route && a.text == "/billing")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "API_URL")
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "ENABLE_NEW_UI")
        );

        // Negative checks
        assert!(!out.symbols.iter().any(|s| s.name == "IgnoredComment"));
        assert!(!out.anchors.iter().any(|a| a.text == "do not index"));
    }
}
