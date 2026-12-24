//! Zero-crate SQL DDL extractor.
//!
//! Skips `--` line comments, `/* */` block comments, and single-quoted string literals so fake
//! statements inside comments or literals are never extracted. Maps tables, views,
//! functions/procedures, and indexes to existing `SymbolKind` variants.

use crate::error::Result;
use crate::extract::common::path_is_test;
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language, RawSymbol, SymbolKind};

const MAX_SIGNATURE_CHARS: usize = 200;

/// Stateless SQL DDL symbol extractor.
pub(crate) struct SqlExtractor;

impl LanguageExtractor for SqlExtractor {
    fn language(&self) -> Language {
        Language::Sql
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["sql"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        if text.is_empty() {
            return Ok(empty_file());
        }

        let is_test = path_is_test(path);
        let mut scanner = SqlScanner::new(text.as_bytes());
        let mut symbols = Vec::new();

        while let Some(tok) = scanner.next_token() {
            if !tok.is_keyword("CREATE") {
                continue;
            }
            let start_line = tok.line;
            let start_byte = tok.start;

            let Some(kind_tok) = skip_create_modifiers(&mut scanner) else {
                break;
            };

            let kind = if kind_tok.is_keyword("TABLE") {
                SymbolKind::Struct
            } else if kind_tok.is_keyword("VIEW") {
                SymbolKind::Interface
            } else if kind_tok.is_keyword("FUNCTION") || kind_tok.is_keyword("PROCEDURE") {
                SymbolKind::Function
            } else if kind_tok.is_keyword("INDEX") {
                SymbolKind::Const
            } else {
                continue;
            };

            let Some(first_name_tok) = skip_if_not_exists(&mut scanner) else {
                break;
            };

            let (qualified_name, name, mut last_end) =
                read_qualified_name(&mut scanner, first_name_tok);
            if name.is_empty() {
                continue;
            }

            let mut end_line = start_line;
            let mut end_byte = last_end;
            let mut sig_end = last_end;
            let mut sig_done = false;

            if kind == SymbolKind::Const {
                // Keep reading ON [schema.]table into the signature until ';' or EOF.
                while let Some(t) = scanner.next_token() {
                    if t.is_punct(b';') {
                        end_line = t.line;
                        end_byte = t.end;
                        if !sig_done {
                            sig_end = t.start;
                            sig_done = true;
                        }
                        break;
                    }
                    if t.is_punct(b'(') && !sig_done {
                        sig_end = t.start;
                        sig_done = true;
                    }
                    end_line = t.line;
                    end_byte = t.end;
                    if !sig_done {
                        last_end = t.end;
                    }
                }
            } else {
                while let Some(t) = scanner.next_token() {
                    if !sig_done && (t.is_punct(b'(') || t.is_punct(b';') || t.is_keyword("AS")) {
                        sig_end = t.start;
                        sig_done = true;
                    }
                    end_line = t.line;
                    end_byte = t.end;
                    if t.is_punct(b';') {
                        break;
                    }
                    if !sig_done {
                        last_end = t.end;
                    }
                }
            }

            if !sig_done {
                sig_end = last_end;
            }

            let sig_slice = text.as_bytes().get(start_byte..sig_end).unwrap_or(&[]);
            let signature = normalize_signature(std::str::from_utf8(sig_slice).unwrap_or(""));

            symbols.push(RawSymbol {
                name,
                qualified_name,
                kind,
                start_line,
                end_line,
                start_byte: u32::try_from(start_byte).unwrap_or(u32::MAX),
                end_byte: u32::try_from(end_byte).unwrap_or(u32::MAX),
                signature,
                docstring: String::new(),
                is_test,
                is_public: true,
            });
        }

        Ok(ExtractedFile {
            symbols,
            anchors: Vec::new(),
            imports: Vec::new(),
        })
    }
}

fn empty_file() -> ExtractedFile {
    ExtractedFile {
        symbols: Vec::new(),
        anchors: Vec::new(),
        imports: Vec::new(),
    }
}

#[derive(Clone, Copy)]
struct SqlTok<'a> {
    raw: &'a [u8],
    start: usize,
    end: usize,
    line: u32,
    quoted: bool,
}

impl<'a> SqlTok<'a> {
    fn is_keyword(&self, kw: &str) -> bool {
        !self.quoted && self.raw.eq_ignore_ascii_case(kw.as_bytes())
    }

    fn is_punct(&self, ch: u8) -> bool {
        !self.quoted && self.raw == [ch]
    }

    fn clean_ident(&self) -> String {
        let s = std::str::from_utf8(self.raw).unwrap_or("");
        if self.quoted && s.len() >= 2 {
            s[1..s.len() - 1].to_string()
        } else {
            s.to_string()
        }
    }
}

struct SqlScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    peeked: Option<SqlTok<'a>>,
}

impl<'a> SqlScanner<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            line: 0,
            peeked: None,
        }
    }

    fn peek(&mut self) -> Option<SqlTok<'a>> {
        if self.peeked.is_none() {
            self.peeked = self.scan_next();
        }
        self.peeked
    }

    fn next_token(&mut self) -> Option<SqlTok<'a>> {
        if let Some(tok) = self.peeked.take() {
            return Some(tok);
        }
        self.scan_next()
    }

    fn scan_next(&mut self) -> Option<SqlTok<'a>> {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            match b {
                b'\n' => {
                    self.line = self.line.saturating_add(1);
                    self.pos += 1;
                }
                b' ' | b'\t' | b'\r' => {
                    self.pos += 1;
                }
                b'-' if self.bytes.get(self.pos + 1) == Some(&b'-') => {
                    self.pos += 2;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                b'/' if self.bytes.get(self.pos + 1) == Some(&b'*') => {
                    self.pos += 2;
                    while self.pos + 1 < self.bytes.len() {
                        if self.bytes[self.pos] == b'\n' {
                            self.line = self.line.saturating_add(1);
                        }
                        if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                            self.pos += 2;
                            break;
                        }
                        self.pos += 1;
                    }
                }
                b'$' if self.bytes.get(self.pos + 1) == Some(&b'$') => {
                    // Skip PostgreSQL dollar-quoted body ($$ ... $$).
                    self.pos += 2;
                    while self.pos + 1 < self.bytes.len() {
                        if self.bytes[self.pos] == b'\n' {
                            self.line = self.line.saturating_add(1);
                        }
                        if self.bytes[self.pos] == b'$' && self.bytes[self.pos + 1] == b'$' {
                            self.pos += 2;
                            break;
                        }
                        self.pos += 1;
                    }
                }
                b'\'' => {
                    // Skip single-quoted string literal ('' escapes a quote).
                    self.pos += 1;
                    while self.pos < self.bytes.len() {
                        let c = self.bytes[self.pos];
                        if c == b'\n' {
                            self.line = self.line.saturating_add(1);
                        }
                        if c == b'\'' {
                            self.pos += 1;
                            if self.bytes.get(self.pos) == Some(&b'\'') {
                                self.pos += 1;
                                continue;
                            }
                            break;
                        }
                        self.pos += 1;
                    }
                }
                b'"' | b'`' => {
                    let quote = b;
                    let start = self.pos;
                    let line = self.line;
                    self.pos += 1;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
                        if self.bytes[self.pos] == b'\n' {
                            self.line = self.line.saturating_add(1);
                        }
                        self.pos += 1;
                    }
                    if self.pos < self.bytes.len() {
                        self.pos += 1;
                    }
                    let end = self.pos;
                    return Some(SqlTok {
                        raw: &self.bytes[start..end],
                        start,
                        end,
                        line,
                        quoted: true,
                    });
                }
                b'[' => {
                    let start = self.pos;
                    let line = self.line;
                    self.pos += 1;
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b']' {
                        if self.bytes[self.pos] == b'\n' {
                            self.line = self.line.saturating_add(1);
                        }
                        self.pos += 1;
                    }
                    if self.pos < self.bytes.len() {
                        self.pos += 1;
                    }
                    let end = self.pos;
                    return Some(SqlTok {
                        raw: &self.bytes[start..end],
                        start,
                        end,
                        line,
                        quoted: true,
                    });
                }
                b';' | b'(' | b')' | b'.' | b',' => {
                    let start = self.pos;
                    let line = self.line;
                    self.pos += 1;
                    return Some(SqlTok {
                        raw: &self.bytes[start..self.pos],
                        start,
                        end: self.pos,
                        line,
                        quoted: false,
                    });
                }
                c if is_ident_start(c) => {
                    let start = self.pos;
                    let line = self.line;
                    self.pos += 1;
                    while self.pos < self.bytes.len() && is_ident_cont(self.bytes[self.pos]) {
                        self.pos += 1;
                    }
                    return Some(SqlTok {
                        raw: &self.bytes[start..self.pos],
                        start,
                        end: self.pos,
                        line,
                        quoted: false,
                    });
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        None
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn skip_create_modifiers<'a>(scanner: &mut SqlScanner<'a>) -> Option<SqlTok<'a>> {
    loop {
        let tok = scanner.next_token()?;
        if tok.is_keyword("OR") {
            if let Some(next) = scanner.peek()
                && next.is_keyword("REPLACE")
            {
                let _ = scanner.next_token();
            }
            continue;
        }
        if tok.is_keyword("TEMP")
            || tok.is_keyword("TEMPORARY")
            || tok.is_keyword("UNIQUE")
            || tok.is_keyword("MATERIALIZED")
        {
            continue;
        }
        return Some(tok);
    }
}

fn skip_if_not_exists<'a>(scanner: &mut SqlScanner<'a>) -> Option<SqlTok<'a>> {
    let tok = scanner.next_token()?;
    if tok.is_keyword("IF")
        && let Some(next) = scanner.peek()
        && next.is_keyword("NOT")
    {
        let _ = scanner.next_token();
        if let Some(exists) = scanner.peek()
            && exists.is_keyword("EXISTS")
        {
            let _ = scanner.next_token();
        }
        return scanner.next_token();
    }
    Some(tok)
}

fn read_qualified_name<'a>(
    scanner: &mut SqlScanner<'a>,
    first: SqlTok<'a>,
) -> (String, String, usize) {
    let mut parts = vec![first.clean_ident()];
    let mut last_end = first.end;
    while let Some(dot) = scanner.peek() {
        if !dot.is_punct(b'.') {
            break;
        }
        let _ = scanner.next_token();
        let Some(seg) = scanner.next_token() else {
            break;
        };
        last_end = seg.end;
        parts.push(seg.clean_ident());
    }
    let name = parts.last().cloned().unwrap_or_default();
    let qualified = parts.join(".");
    (qualified, name, last_end)
}

fn normalize_signature(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_SIGNATURE_CHARS));
    let mut prev_space = false;
    let mut count = 0usize;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
        } else {
            out.push(ch);
            prev_space = false;
            count += 1;
        }
        if count >= MAX_SIGNATURE_CHARS {
            break;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::SqlExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::SymbolKind;

    #[test]
    fn extracts_ddl_symbols_with_schemas_and_line_ranges() {
        let sql = "\
CREATE TABLE IF NOT EXISTS public.users (
    id BIGINT PRIMARY KEY
);

CREATE MATERIALIZED VIEW analytics.active_users AS
SELECT id FROM public.users;

CREATE OR REPLACE FUNCTION public.get_user(p_id BIGINT)
RETURNS VOID AS $$
BEGIN
END;
$$;

CREATE UNIQUE INDEX idx_users_id ON public.users (id);
";
        let out = SqlExtractor
            .extract("db/schema.sql", sql.as_bytes())
            .expect("sql");
        assert_eq!(out.symbols.len(), 4);

        let users = &out.symbols[0];
        assert_eq!(users.name, "users");
        assert_eq!(users.qualified_name, "public.users");
        assert_eq!(users.kind, SymbolKind::Struct);
        assert_eq!((users.start_line, users.end_line), (0, 2));
        assert!(users.is_public);
        assert!(!users.is_test);

        let view = &out.symbols[1];
        assert_eq!(view.name, "active_users");
        assert_eq!(view.qualified_name, "analytics.active_users");
        assert_eq!(view.kind, SymbolKind::Interface);
        assert_eq!((view.start_line, view.end_line), (4, 5));

        let func = &out.symbols[2];
        assert_eq!(func.name, "get_user");
        assert_eq!(func.qualified_name, "public.get_user");
        assert_eq!(func.kind, SymbolKind::Function);
        assert_eq!((func.start_line, func.end_line), (7, 11));

        let idx = &out.symbols[3];
        assert_eq!(idx.name, "idx_users_id");
        assert_eq!(idx.qualified_name, "idx_users_id");
        assert_eq!(idx.kind, SymbolKind::Const);
        assert_eq!((idx.start_line, idx.end_line), (13, 13));
        assert_eq!(
            idx.signature,
            "CREATE UNIQUE INDEX idx_users_id ON public.users"
        );
    }

    #[test]
    fn ignores_ddl_inside_comments_and_string_literals() {
        let sql = "\
-- CREATE TABLE fake_line (id INT);
/*
CREATE TABLE fake_block (id INT);
*/
INSERT INTO logs VALUES ('CREATE TABLE fake_str (id INT);');
CREATE TABLE \"real_table\" (id INT);
";
        let out = SqlExtractor
            .extract("db/test.sql", sql.as_bytes())
            .expect("sql");
        assert_eq!(out.symbols.len(), 1);
        assert_eq!(out.symbols[0].name, "real_table");
    }

    #[test]
    fn handles_empty_and_unterminated_statements() {
        assert!(
            SqlExtractor
                .extract("empty.sql", b"")
                .expect("empty")
                .symbols
                .is_empty()
        );

        let sql = "CREATE TABLE dangling (id INT";
        let out = SqlExtractor
            .extract("dangling.sql", sql.as_bytes())
            .expect("dangling");
        assert_eq!(out.symbols.len(), 1);
        assert_eq!(out.symbols[0].name, "dangling");
    }
}
