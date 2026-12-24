//! Shared helpers for tree-sitter extractors.
//!
//! Byte slicing guards against out-of-bounds spans and invalid UTF-8 by returning empty strings.

use tree_sitter::Node;

use crate::types::{AnchorScope, RawAnchor, RawAnchorOwner};

/// Returns the UTF-8 text covered by `node`, or `""` on invalid bounds or non-UTF-8 bytes.
pub(crate) fn node_text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    let start = node.start_byte();
    let end = node.end_byte();
    let Some(slice) = source.get(start..end) else {
        return "";
    };
    std::str::from_utf8(slice).unwrap_or("")
}

const MAX_SIGNATURE_SCAN_BYTES: usize = 0x400;
const MAX_SIGNATURE_CHARS: usize = 200;
pub(crate) const MAX_ANCHOR_CHARS: usize = 240;

/// Normalizes whitespace and caps anchor text to `MAX_ANCHOR_CHARS` (UTF-8 safe).
///
/// Returns `None` if the text is empty or contains no alphanumeric characters.
pub(crate) fn clean_anchor_text(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_ANCHOR_CHARS));
    let mut prev_space = false;
    let mut char_count = 0usize;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
                char_count += 1;
            }
        } else {
            out.push(ch);
            prev_space = false;
            char_count += 1;
        }
        if char_count >= MAX_ANCHOR_CHARS {
            break;
        }
    }

    let trimmed = out.trim_end();
    if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Strips a single layer of matching surrounding quotes (`"`, `'`, or `` ` ``).
pub(crate) fn strip_quotes(raw: &str) -> &str {
    let t = raw.trim();
    for q in ['"', '\'', '`'] {
        if let Some(inner) = t.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return inner;
        }
    }
    t
}

/// Appends a cleaned `RawAnchor` owned by `owner_sym` (or structural `"module"` at top level).
pub(crate) fn push_anchor(
    anchors: &mut Vec<RawAnchor>,
    owner_sym: Option<usize>,
    scope: AnchorScope,
    raw: &str,
    line: u32,
) {
    let Some(text) = clean_anchor_text(raw) else {
        return;
    };
    let owner = match owner_sym {
        Some(idx) => RawAnchorOwner::SymbolIndex(idx),
        None => RawAnchorOwner::Structural("module".to_string()),
    };
    anchors.push(RawAnchor {
        owner,
        scope,
        text,
        line,
    });
}

pub(crate) fn extract_signature(node: Node<'_>, source: &[u8], body_delimiters: &[u8]) -> String {
    let start = node.start_byte();
    let end = node.end_byte();
    let Some(slice) = source.get(start..end) else {
        return String::new();
    };

    let scan_len = slice.len().min(MAX_SIGNATURE_SCAN_BYTES);
    let scan = &slice[..scan_len];
    let mut cut = scan_len;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_string = false;
    let mut i = 0usize;

    while i < scan_len {
        let byte = scan[i];
        if in_string {
            if byte == b'\\' {
                i += 2;
                continue;
            }
            if byte == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
            }
            b'\'' => {
                if let Some(skip) = char_literal_len(&scan[i..]) {
                    i += skip;
                    continue;
                }
            }
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ if paren_depth == 0 && bracket_depth == 0 && body_delimiters.contains(&byte) => {
                cut = i;
                break;
            }
            _ => {}
        }
        i += 1;
    }

    let raw = std::str::from_utf8(slice.get(..cut).unwrap_or(&[])).unwrap_or("");
    let mut normalized = String::with_capacity(raw.len().min(MAX_SIGNATURE_CHARS));
    let mut prev_space = false;
    let mut char_count = 0usize;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !normalized.is_empty() && !prev_space {
                normalized.push(' ');
                prev_space = true;
                char_count += 1;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
            char_count += 1;
        }
        if char_count >= MAX_SIGNATURE_CHARS {
            break;
        }
    }

    normalized.trim_end().to_string()
}

/// Returns the byte length of a Rust/C-style char literal at the start of `bytes`,
/// distinguishing `'x'` / `'\n'` / `'\u{7b}'` from Rust lifetimes like `'a`.
fn char_literal_len(bytes: &[u8]) -> Option<usize> {
    if bytes.first().copied() != Some(b'\'') || bytes.len() < 3 {
        return None;
    }
    if bytes[1] == b'\\' {
        let mut i = 2usize;
        let max_len = bytes.len().min(12);
        while i < max_len {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            i += 1;
        }
        return None;
    }
    if bytes[1] == b'\'' {
        return None;
    }
    let ch = std::str::from_utf8(&bytes[1..]).ok()?.chars().next()?;
    let close = 1 + ch.len_utf8();
    if bytes.get(close).copied() == Some(b'\'') {
        Some(close + 1)
    } else {
        None
    }
}

pub(crate) fn path_is_test(path: &str) -> bool {
    path.contains("/tests/")
        || path.starts_with("tests/")
        || path.contains("__tests__/")
        || path.contains("_test.")
        || path.contains(".test.")
        || path.contains(".spec.")
}

#[cfg(test)]
mod tests {
    use super::path_is_test;

    #[test]
    fn detects_test_paths() {
        assert!(path_is_test("src/tests/auth.rs"));
        assert!(path_is_test("tests/integration.rs"));
        assert!(path_is_test("web/__tests__/app.tsx"));
        assert!(path_is_test("pkg/foo_test.go"));
        assert!(path_is_test("src/app.test.ts"));
        assert!(path_is_test("src/app.spec.js"));
        assert!(!path_is_test("src/contest.rs"));
        assert!(!path_is_test("src/main.rs"));
    }

    #[test]
    fn extract_signature_handles_multiline_and_utf8_truncation() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .expect("rust lang");
        let rust_src = b"pub fn alpha(\n    a: i32,\n    b: &str,\n) -> bool {\n    true\n}\n";
        let tree = parser.parse(rust_src, None).expect("parse");
        let fn_node = tree.root_node().named_child(0).expect("fn node");
        assert_eq!(
            super::extract_signature(fn_node, rust_src, b"{;"),
            "pub fn alpha( a: i32, b: &str, ) -> bool"
        );

        let long_name = "あ".repeat(250);
        let long_src = format!("fn {long_name}() {{}}");
        let long_tree = parser.parse(long_src.as_bytes(), None).expect("parse long");
        let long_fn = long_tree.root_node().named_child(0).expect("long fn");
        let sig = super::extract_signature(long_fn, long_src.as_bytes(), b"{;");
        assert_eq!(sig.chars().count(), 200);
    }

    #[test]
    fn extract_signature_preserves_array_types_generics_and_tuples() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .expect("rust lang");

        let cases = [
            (
                "fn get_trigram_postings(&self, trigram: [u8; 3]) -> Result<Vec<SymbolId>> { Ok(vec![]) }",
                "fn get_trigram_postings(&self, trigram: [u8; 3]) -> Result<Vec<SymbolId>>",
            ),
            (
                "pub(crate) fn encode_trigram_vec(values: &[[u8; 3]]) -> Vec<u8> { vec![] }",
                "pub(crate) fn encode_trigram_vec(values: &[[u8; 3]]) -> Vec<u8>",
            ),
            (
                "pub fn pair<'a, T>(a: &'a T, b: (i32, [u8; 2])) -> &'a T { a }",
                "pub fn pair<'a, T>(a: &'a T, b: (i32, [u8; 2])) -> &'a T",
            ),
        ];

        for (src, expected) in cases {
            let tree = parser.parse(src.as_bytes(), None).expect("parse");
            let fn_node = tree.root_node().named_child(0).expect("fn node");
            assert_eq!(
                super::extract_signature(fn_node, src.as_bytes(), b"{;"),
                expected
            );
        }
    }

    #[test]
    fn node_text_handles_valid_and_invalid_utf8() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .expect("rust lang");
        let valid = b"fn ok() {}";
        let tree = parser.parse(valid, None).expect("parse");
        assert_eq!(super::node_text(tree.root_node(), valid), "fn ok() {}");

        let invalid = [0xffu8, 0xfe, 0xfd, 0xfc, 0xfb, 0xfa, 0xf9, 0xf8, 0xf7, 0xf6];
        assert_eq!(super::node_text(tree.root_node(), &invalid), "");
    }
}
