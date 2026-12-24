//! Zero-crate extractors for `.env`, TOML, YAML, and JSON configuration and i18n files.
//!
//! All parsers degrade gracefully on malformed or truncated input without panicking.
//! Security invariant: `.env` values are never indexed, and secret-like TOML key values are
//! omitted from emitted anchors.

use crate::error::Result;
use crate::extract::common::{clean_anchor_text, strip_quotes};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawAnchorOwner};

const MAX_CONFIG_ANCHORS: usize = 512;
const MAX_TOML_VALUE_CHARS: usize = 80;

/// Stateless `.env` key-only extractor (`AnchorScope::ConfigEnv`).
pub(crate) struct EnvExtractor;

impl LanguageExtractor for EnvExtractor {
    fn language(&self) -> Language {
        Language::Env
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["env"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let owner_name = filename_of(path).to_string();
        let mut anchors = Vec::new();

        for (idx, line) in text.lines().enumerate() {
            if anchors.len() >= MAX_CONFIG_ANCHORS {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let body = strip_export_prefix(trimmed);
            let Some((raw_key, _)) = body.split_once('=') else {
                continue;
            };
            let key = raw_key.trim();
            if key.is_empty() || key.contains(char::is_whitespace) {
                continue;
            }
            let Some(cleaned) = clean_anchor_text(key) else {
                continue;
            };
            let line_no = u32::try_from(idx).unwrap_or(u32::MAX);
            anchors.push(RawAnchor {
                owner: RawAnchorOwner::Structural(owner_name.clone()),
                scope: AnchorScope::ConfigEnv,
                text: cleaned,
                line: line_no,
            });
        }

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

/// Stateless TOML extractor emitting dotted keys and short non-secret string values.
pub(crate) struct TomlExtractor;

impl LanguageExtractor for TomlExtractor {
    fn language(&self) -> Language {
        Language::Toml
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["toml"]
    }

    fn extract(&self, _path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let mut anchors = Vec::new();
        let mut current_table = String::new();

        for (idx, line) in text.lines().enumerate() {
            if anchors.len() >= MAX_CONFIG_ANCHORS {
                break;
            }
            let stripped = strip_hash_comment(line, false).trim();
            if stripped.is_empty() {
                continue;
            }
            if let Some(inner) = stripped
                .strip_prefix("[[")
                .and_then(|s| s.strip_suffix("]]"))
            {
                current_table = inner.trim().to_string();
                continue;
            }
            if let Some(inner) = stripped.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                current_table = inner.trim().to_string();
                continue;
            }
            let Some((raw_key, raw_val)) = split_outside_quotes(stripped, '=') else {
                continue;
            };
            let key = strip_quotes(raw_key.trim());
            if key.is_empty() {
                continue;
            }
            let dotted = if current_table.is_empty() {
                key.to_string()
            } else {
                format!("{current_table}.{key}")
            };
            let owner = if current_table.is_empty() {
                "root".to_string()
            } else {
                current_table.clone()
            };
            let val_trimmed = raw_val.trim();
            let candidate = if !is_secret_key(&dotted)
                && let Some(unquoted) = extract_short_toml_string(val_trimmed)
            {
                format!("{dotted} = {unquoted}")
            } else {
                dotted
            };

            if let Some(cleaned) = clean_anchor_text(&candidate) {
                let line_no = u32::try_from(idx).unwrap_or(u32::MAX);
                anchors.push(RawAnchor {
                    owner: RawAnchorOwner::Structural(owner),
                    scope: AnchorScope::ConfigEnv,
                    text: cleaned,
                    line: line_no,
                });
            }
        }

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

/// Stateless YAML indentation-based key and i18n value extractor.
pub(crate) struct YamlExtractor;

impl LanguageExtractor for YamlExtractor {
    fn language(&self) -> Language {
        Language::Yaml
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["yaml", "yml"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        let i18n = is_i18n_path(path);
        let mut stack: Vec<(usize, String)> = Vec::new();
        let mut anchors = Vec::new();

        for (idx, line) in text.lines().enumerate() {
            if anchors.len() >= MAX_CONFIG_ANCHORS {
                break;
            }
            let stripped = strip_hash_comment(line, true);
            let trimmed = stripped.trim();
            if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
                continue;
            }

            let leading = stripped
                .bytes()
                .take_while(|b| *b == b' ' || *b == b'\t')
                .count();
            let after_indent = &stripped[leading..];
            let (key_indent, content) = if let Some(rest) = after_indent.strip_prefix("- ") {
                (leading + 2, rest)
            } else {
                (leading, after_indent)
            };

            let Some((raw_key, raw_val)) = split_yaml_mapping(content) else {
                continue;
            };
            let key = strip_quotes(raw_key.trim());
            if key.is_empty() {
                continue;
            }

            while let Some((lvl, _)) = stack.last() {
                if *lvl >= key_indent {
                    stack.pop();
                } else {
                    break;
                }
            }
            stack.push((key_indent, key.to_string()));

            let dotted = stack
                .iter()
                .map(|(_, k)| k.as_str())
                .collect::<Vec<_>>()
                .join(".");
            let line_no = u32::try_from(idx).unwrap_or(u32::MAX);

            if i18n {
                let val_trimmed = raw_val.trim();
                if is_yaml_scalar_value(val_trimmed)
                    && let Some(cleaned) = clean_anchor_text(strip_quotes(val_trimmed))
                {
                    anchors.push(RawAnchor {
                        owner: RawAnchorOwner::Structural(dotted),
                        scope: AnchorScope::I18n,
                        text: cleaned,
                        line: line_no,
                    });
                }
            } else {
                let top_level = stack
                    .first()
                    .map_or_else(|| key.to_string(), |(_, k)| k.clone());
                if let Some(cleaned) = clean_anchor_text(&dotted) {
                    anchors.push(RawAnchor {
                        owner: RawAnchorOwner::Structural(top_level),
                        scope: AnchorScope::ConfigEnv,
                        text: cleaned,
                        line: line_no,
                    });
                }
            }
        }

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

/// Stateless streaming JSON tokenizer extracting config key paths or i18n leaf strings.
pub(crate) struct JsonExtractor;

impl LanguageExtractor for JsonExtractor {
    fn language(&self) -> Language {
        Language::Json
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["json"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let i18n = is_i18n_path(path);
        let mut scanner = JsonScanner::new(source);
        let mut stack: Vec<JsonFrame> = Vec::new();
        let mut anchors = Vec::new();

        while let Some(tok) = scanner.next_token() {
            if anchors.len() >= MAX_CONFIG_ANCHORS {
                break;
            }
            match tok {
                JsonTok::LBrace => {
                    stack.push(JsonFrame::Object {
                        expect_key: true,
                        current_key: None,
                    });
                }
                JsonTok::RBrace => {
                    if matches!(stack.last(), Some(JsonFrame::Object { .. })) {
                        stack.pop();
                    }
                }
                JsonTok::LBracket => {
                    stack.push(JsonFrame::Array);
                }
                JsonTok::RBracket => {
                    if matches!(stack.last(), Some(JsonFrame::Array)) {
                        stack.pop();
                    }
                }
                JsonTok::Comma => {
                    if let Some(JsonFrame::Object {
                        expect_key,
                        current_key,
                    }) = stack.last_mut()
                    {
                        *expect_key = true;
                        *current_key = None;
                    }
                }
                JsonTok::Colon => {}
                JsonTok::Str { value, line } => {
                    let is_obj_key = matches!(
                        stack.last(),
                        Some(JsonFrame::Object {
                            expect_key: true,
                            ..
                        })
                    );
                    if is_obj_key {
                        if let Some(JsonFrame::Object {
                            expect_key,
                            current_key,
                        }) = stack.last_mut()
                        {
                            *current_key = Some(value);
                            *expect_key = false;
                        }
                        if !i18n
                            && let Some((dotted, top)) = json_key_path(&stack)
                            && let Some(cleaned) = clean_anchor_text(&dotted)
                        {
                            anchors.push(RawAnchor {
                                owner: RawAnchorOwner::Structural(top),
                                scope: AnchorScope::ConfigEnv,
                                text: cleaned,
                                line,
                            });
                        }
                    } else if i18n
                        && let Some((dotted, _)) = json_key_path(&stack)
                        && let Some(cleaned) = clean_anchor_text(&value)
                    {
                        anchors.push(RawAnchor {
                            owner: RawAnchorOwner::Structural(dotted),
                            scope: AnchorScope::I18n,
                            text: cleaned,
                            line,
                        });
                    }
                }
            }
        }

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

enum JsonFrame {
    Object {
        expect_key: bool,
        current_key: Option<String>,
    },
    Array,
}

enum JsonTok {
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Colon,
    Comma,
    Str { value: String, line: u32 },
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: u32,
}

impl<'a> JsonScanner<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            line: 0,
        }
    }

    fn next_token(&mut self) -> Option<JsonTok> {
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
                b'/' => {
                    if self.bytes.get(self.pos + 1) == Some(&b'/') {
                        self.pos += 2;
                        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                            self.pos += 1;
                        }
                    } else if self.bytes.get(self.pos + 1) == Some(&b'*') {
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
                    } else {
                        self.pos += 1;
                    }
                }
                b'{' => {
                    self.pos += 1;
                    return Some(JsonTok::LBrace);
                }
                b'}' => {
                    self.pos += 1;
                    return Some(JsonTok::RBrace);
                }
                b'[' => {
                    self.pos += 1;
                    return Some(JsonTok::LBracket);
                }
                b']' => {
                    self.pos += 1;
                    return Some(JsonTok::RBracket);
                }
                b':' => {
                    self.pos += 1;
                    return Some(JsonTok::Colon);
                }
                b',' => {
                    self.pos += 1;
                    return Some(JsonTok::Comma);
                }
                b'"' => {
                    let line = self.line;
                    let value = self.read_string();
                    return Some(JsonTok::Str { value, line });
                }
                _ => {
                    self.pos += 1;
                }
            }
        }
        None
    }

    fn read_string(&mut self) -> String {
        self.pos += 1; // opening quote
        let mut raw = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' {
                self.pos += 1;
                let Some(&esc) = self.bytes.get(self.pos) else {
                    break;
                };
                self.pos += 1;
                match esc {
                    b'"' => raw.push(b'"'),
                    b'\\' => raw.push(b'\\'),
                    b'/' => raw.push(b'/'),
                    b'b' => raw.push(0x08),
                    b'f' => raw.push(0x0c),
                    b'n' => raw.push(b' '),
                    b'r' => raw.push(b' '),
                    b't' => raw.push(b' '),
                    b'u' => {
                        if let Some(hex_slice) = self.bytes.get(self.pos..self.pos + 4)
                            && let Ok(hex_str) = std::str::from_utf8(hex_slice)
                            && let Ok(code) = u32::from_str_radix(hex_str, 16)
                            && let Some(ch) = char::from_u32(code)
                        {
                            let mut buf = [0u8; 4];
                            raw.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                            self.pos += 4;
                        }
                    }
                    other => raw.push(other),
                }
                continue;
            }
            if b == b'"' {
                self.pos += 1;
                break;
            }
            if b == b'\n' {
                self.line = self.line.saturating_add(1);
            }
            raw.push(b);
            self.pos += 1;
        }
        String::from_utf8_lossy(&raw).into_owned()
    }
}

fn json_key_path(stack: &[JsonFrame]) -> Option<(String, String)> {
    let mut parts: Vec<&str> = Vec::new();
    for frame in stack {
        if let JsonFrame::Object {
            current_key: Some(k),
            ..
        } = frame
        {
            parts.push(k.as_str());
        }
    }
    let first = (*parts.first()?).to_string();
    Some((parts.join("."), first))
}

fn empty_file() -> ExtractedFile {
    ExtractedFile {
        symbols: Vec::new(),
        anchors: Vec::new(),
        imports: Vec::new(),
    }
}

fn filename_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn strip_export_prefix(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix("export")
        && rest.starts_with(char::is_whitespace)
    {
        return rest.trim_start();
    }
    line
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.contains("secret")
        || lower.contains("token")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("private_key")
}

/// Returns `true` when `path` looks like a localization/translation resource.
pub(crate) fn is_i18n_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    const DIRS: &[&str] = &["/i18n/", "/locales/", "/locale/", "/translations/"];
    for dir in DIRS {
        if normalized.contains(dir) || normalized.starts_with(&dir[1..]) {
            return true;
        }
    }

    let name = filename_of(&normalized);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if ext != "json" && ext != "yaml" && ext != "yml" {
        return false;
    }
    is_locale_tag(stem)
}

fn is_locale_tag(stem: &str) -> bool {
    if let Some((lang, region)) = stem.split_once(['-', '_']) {
        (2..=3).contains(&lang.len())
            && lang.bytes().all(|b| b.is_ascii_lowercase())
            && (2..=4).contains(&region.len())
            && region.bytes().all(|b| b.is_ascii_alphanumeric())
    } else {
        stem.len() == 2 && stem.bytes().all(|b| b.is_ascii_lowercase())
    }
}

fn strip_hash_comment(line: &str, require_leading_space: bool) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut prev = b' ';
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && in_double {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
        } else if b == b'"' && !in_single {
            in_double = !in_double;
        } else if b == b'#'
            && !in_single
            && !in_double
            && (!require_leading_space || i == 0 || prev == b' ' || prev == b'\t')
        {
            return &line[..i];
        }
        prev = b;
        i += 1;
    }
    line
}

fn split_outside_quotes(line: &str, delim: char) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_esc = false;
    for (idx, ch) in line.char_indices() {
        if prev_esc {
            prev_esc = false;
            continue;
        }
        if ch == '\\' && in_double {
            prev_esc = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == delim && !in_single && !in_double {
            return Some((&line[..idx], &line[idx + ch.len_utf8()..]));
        }
    }
    None
}

fn split_yaml_mapping(line: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut prev_esc = false;
    let bytes = line.as_bytes();
    for (idx, ch) in line.char_indices() {
        if prev_esc {
            prev_esc = false;
            continue;
        }
        if ch == '\\' && in_double {
            prev_esc = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == ':' && !in_single && !in_double {
            let next = bytes.get(idx + 1).copied();
            if next.is_none() || next == Some(b' ') || next == Some(b'\t') {
                return Some((&line[..idx], &line[idx + 1..]));
            }
        }
    }
    None
}

fn is_yaml_scalar_value(val: &str) -> bool {
    if val.is_empty() {
        return false;
    }
    !matches!(
        val,
        "|" | ">" | "|-" | ">-" | "|+" | ">+" | "{" | "[" | "{}" | "[]"
    )
}

fn extract_short_toml_string(val: &str) -> Option<&str> {
    let inner = val
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?;
    if inner.is_empty() || inner.chars().count() > MAX_TOML_VALUE_CHARS {
        return None;
    }
    Some(inner)
}

#[cfg(test)]
mod tests {
    use super::{EnvExtractor, JsonExtractor, TomlExtractor, YamlExtractor, is_i18n_path};
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, RawAnchorOwner};

    #[test]
    fn env_extractor_indexes_keys_only_and_never_values() {
        let src = "\
# database config
DATABASE_URL=postgres://user:SUPER_SECRET_PASSWORD_123@localhost/db
export PORT=8080
API_TOKEN=SUPER_SECRET_PASSWORD_123
";
        let out = EnvExtractor
            .extract(".env.example", src.as_bytes())
            .expect("env");
        assert!(out.symbols.is_empty());
        assert_eq!(out.anchors.len(), 3);
        assert_eq!(out.anchors[0].text, "DATABASE_URL");
        assert_eq!(out.anchors[0].line, 1);
        assert_eq!(out.anchors[0].scope, AnchorScope::ConfigEnv);
        assert_eq!(
            out.anchors[0].owner,
            RawAnchorOwner::Structural(".env.example".to_string())
        );
        assert_eq!(out.anchors[1].text, "PORT");
        assert_eq!(out.anchors[2].text, "API_TOKEN");

        for anchor in &out.anchors {
            assert!(!anchor.text.contains("SUPER_SECRET_PASSWORD_123"));
            assert!(!anchor.text.contains("postgres://"));
            assert!(!anchor.text.contains("8080"));
        }
    }

    #[test]
    fn toml_extractor_handles_tables_arrays_comments_and_secrets() {
        let src = "\
[package]
name = \"setu\" # crate name
api_key = \"TOP_SECRET_VALUE\"

[[bin]]
name = \"setu-cli\"
";
        let out = TomlExtractor
            .extract("Cargo.toml", src.as_bytes())
            .expect("toml");
        assert_eq!(out.anchors.len(), 3);
        assert_eq!(out.anchors[0].text, "package.name = setu");
        assert_eq!(
            out.anchors[0].owner,
            RawAnchorOwner::Structural("package".to_string())
        );
        assert_eq!(out.anchors[1].text, "package.api_key");
        assert!(!out.anchors[1].text.contains("TOP_SECRET_VALUE"));
        assert_eq!(out.anchors[2].text, "bin.name = setu-cli");
    }

    #[test]
    fn yaml_extractor_handles_config_and_i18n_paths() {
        let cfg = "\
---
server:
  host: localhost # bind addr
  ports:
    - http: 80
";
        let out = YamlExtractor
            .extract("config/app.yaml", cfg.as_bytes())
            .expect("yaml cfg");
        let texts: Vec<&str> = out.anchors.iter().map(|a| a.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["server", "server.host", "server.ports", "server.ports.http"]
        );
        assert_eq!(out.anchors[1].scope, AnchorScope::ConfigEnv);
        assert_eq!(
            out.anchors[1].owner,
            RawAnchorOwner::Structural("server".to_string())
        );

        let locale = "\
billing:
  total: \"Total Revenue\"
";
        let i18n = YamlExtractor
            .extract("locales/en.yaml", locale.as_bytes())
            .expect("yaml i18n");
        assert_eq!(i18n.anchors.len(), 1);
        assert_eq!(i18n.anchors[0].scope, AnchorScope::I18n);
        assert_eq!(i18n.anchors[0].text, "Total Revenue");
        assert_eq!(
            i18n.anchors[0].owner,
            RawAnchorOwner::Structural("billing.total".to_string())
        );
    }

    #[test]
    fn json_extractor_handles_config_and_i18n_and_caps_huge_inputs() {
        let pkg = r#"{
  "scripts": {
    "build": "cargo build --release"
  }
}"#;
        let out = JsonExtractor
            .extract("package.json", pkg.as_bytes())
            .expect("json pkg");
        let texts: Vec<&str> = out.anchors.iter().map(|a| a.text.as_str()).collect();
        assert!(texts.contains(&"scripts"));
        assert!(texts.contains(&"scripts.build"));
        assert_eq!(out.anchors[1].scope, AnchorScope::ConfigEnv);

        let locale = r#"{"billing": {"total": "Total Revenue"}}"#;
        let i18n = JsonExtractor
            .extract("src/locales/en.json", locale.as_bytes())
            .expect("json i18n");
        assert_eq!(i18n.anchors.len(), 1);
        assert_eq!(i18n.anchors[0].scope, AnchorScope::I18n);
        assert_eq!(i18n.anchors[0].text, "Total Revenue");
        assert_eq!(
            i18n.anchors[0].owner,
            RawAnchorOwner::Structural("billing.total".to_string())
        );

        // Anchor cap check on large JSON fixture
        let mut huge = String::from("{");
        for i in 0..700 {
            if i > 0 {
                huge.push(',');
            }
            huge.push_str(&format!("\"k{i}\": {i}"));
        }
        huge.push('}');
        let capped = JsonExtractor
            .extract("huge.json", huge.as_bytes())
            .expect("huge json");
        assert_eq!(capped.anchors.len(), 512);
    }

    #[test]
    fn handles_malformed_and_empty_inputs_and_detects_i18n_paths() {
        assert!(is_i18n_path("src/locales/en.json"));
        assert!(is_i18n_path("i18n/fr.yaml"));
        assert!(is_i18n_path("en-US.yml"));
        assert!(!is_i18n_path("package.json"));
        assert!(!is_i18n_path("config/server.yaml"));

        assert!(
            EnvExtractor
                .extract(".env", b"")
                .expect("e")
                .anchors
                .is_empty()
        );
        assert!(
            TomlExtractor
                .extract("a.toml", b"")
                .expect("t")
                .anchors
                .is_empty()
        );
        assert!(
            YamlExtractor
                .extract("a.yaml", b"")
                .expect("y")
                .anchors
                .is_empty()
        );
        assert!(
            JsonExtractor
                .extract("a.json", b"")
                .expect("j")
                .anchors
                .is_empty()
        );

        let _ = JsonExtractor.extract("bad.json", b"{\"a\": \"unterminated\\");
        let _ = TomlExtractor.extract("bad.toml", b"[[unclosed\nkey = \"abc");
        let _ = YamlExtractor.extract("bad.yaml", b"a: \"unterminated\n  b::");
        let _ = EnvExtractor.extract(".env", b"no_equals_sign\n = empty_key\n");
    }
}
