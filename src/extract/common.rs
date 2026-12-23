//! Shared helpers for tree-sitter extractors.
//!
//! Byte slicing guards against out-of-bounds spans and invalid UTF-8 by returning empty strings.

use tree_sitter::Node;

/// Returns the UTF-8 text covered by `node`, or `""` on invalid bounds or non-UTF-8 bytes.
pub(crate) fn node_text<'a>(node: Node<'_>, source: &'a [u8]) -> &'a str {
    let start = node.start_byte();
    let end = node.end_byte();
    let Some(slice) = source.get(start..end) else {
        return "";
    };
    std::str::from_utf8(slice).unwrap_or("")
}

pub(crate) fn extract_signature(node: Node<'_>, source: &[u8], body_delimiters: &[u8]) -> String {
    let start = node.start_byte();
    let end = node.end_byte();
    let Some(slice) = source.get(start..end) else {
        return String::new();
    };

    let mut cut = slice.len();
    for (idx, &byte) in slice.iter().enumerate() {
        if body_delimiters.contains(&byte) || byte == b'\n' || byte == b'\r' {
            cut = idx;
            break;
        }
    }

    let raw = std::str::from_utf8(slice.get(..cut).unwrap_or(&[])).unwrap_or("");
    let mut normalized = String::with_capacity(raw.len().min(200));
    let mut prev_space = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !normalized.is_empty() && !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
        if normalized.chars().count() >= 200 {
            break;
        }
    }

    normalized.trim_end().to_string()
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
}
