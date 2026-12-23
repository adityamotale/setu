//! Identifier and prose tokenization for search indexing and querying.
//!
//! `tokenize_identifier` preserves all alphanumeric tokens including single-character names and
//! stop-words so symbols like `get`, `in`, or `x` stay searchable. `tokenize_text` applies the
//! same splitter and filters short noise and common English/code stop-words.

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "for", "if", "in", "into", "is", "it", "of",
    "on", "or", "pub", "return", "self", "that", "the", "this", "to", "use", "with",
];

/// Splits an identifier, path, or phrase into lowercased alphanumeric tokens.
///
/// Splits on non-alphanumeric boundaries, `lowercase/digit -> uppercase` transitions, and
/// `acronym -> PascalCase` boundaries (such as `HTTPServer` -> `["http", "server"]`).
pub(crate) fn tokenize_identifier(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut prev: Option<char> = None;

    while let Some(ch) = chars.next() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            prev = None;
            continue;
        }

        if let Some(p) = prev {
            let next = chars.peek().copied();
            let boundary = ((p.is_lowercase() || p.is_numeric()) && ch.is_uppercase())
                || (p.is_uppercase() && ch.is_uppercase() && next.is_some_and(char::is_lowercase));

            if boundary && !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        }

        for lower in ch.to_lowercase() {
            current.push(lower);
        }
        prev = Some(ch);
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

/// Tokenizes prose, signatures, or docstrings and removes 1-char tokens and stop-words.
pub(crate) fn tokenize_text(input: &str) -> Vec<String> {
    tokenize_identifier(input)
        .into_iter()
        .filter(|tok| tok.chars().count() >= 2 && STOP_WORDS.binary_search(&tok.as_str()).is_err())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{tokenize_identifier, tokenize_text};

    #[test]
    fn splits_camel_pascal_acronyms_and_separators() {
        assert_eq!(
            tokenize_identifier("getUserById"),
            ["get", "user", "by", "id"]
        );
        assert_eq!(tokenize_identifier("HTTPServer"), ["http", "server"]);
        assert_eq!(
            tokenize_identifier("parseJSONData"),
            ["parse", "json", "data"]
        );
        assert_eq!(
            tokenize_identifier("snake_case_name"),
            ["snake", "case", "name"]
        );
        assert_eq!(
            tokenize_identifier("kebab-case-name"),
            ["kebab", "case", "name"]
        );
        assert_eq!(
            tokenize_identifier("crate::io::reader"),
            ["crate", "io", "reader"]
        );
        assert_eq!(
            tokenize_identifier("src/io/reader.rs"),
            ["src", "io", "reader", "rs"]
        );
    }

    #[test]
    fn keeps_digits_attached_to_run() {
        assert_eq!(tokenize_identifier("sha256"), ["sha256"]);
        assert_eq!(tokenize_identifier("v2Api"), ["v2", "api"]);
        assert_eq!(tokenize_identifier("utf16_offset"), ["utf16", "offset"]);
    }

    #[test]
    fn text_filters_stop_words_and_short_tokens() {
        assert_eq!(tokenize_identifier("from in x"), ["from", "in", "x"]);
        assert_eq!(tokenize_text("from in x"), ["from"]);
        assert_eq!(
            tokenize_text("pub fn to parse the data with a self ref"),
            ["fn", "parse", "data", "ref"]
        );
    }

    #[test]
    fn handles_empty_punctuation_and_unicode() {
        assert!(tokenize_identifier("").is_empty());
        assert!(tokenize_identifier("---::/\\...").is_empty());
        assert_eq!(tokenize_identifier("caféHandler"), ["café", "handler"]);
    }
}
