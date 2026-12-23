use std::path::Path;

use crate::types::Language;

pub(crate) fn detect_language(path: &Path) -> Language {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return Language::Unknown;
    };

    if ext.eq_ignore_ascii_case("rs") {
        Language::Rust
    } else if ext.eq_ignore_ascii_case("py") || ext.eq_ignore_ascii_case("pyi") {
        Language::Python
    } else if ext.eq_ignore_ascii_case("js")
        || ext.eq_ignore_ascii_case("mjs")
        || ext.eq_ignore_ascii_case("cjs")
        || ext.eq_ignore_ascii_case("jsx")
    {
        Language::JavaScript
    } else if ext.eq_ignore_ascii_case("ts")
        || ext.eq_ignore_ascii_case("mts")
        || ext.eq_ignore_ascii_case("cts")
        || ext.eq_ignore_ascii_case("tsx")
    {
        Language::TypeScript
    } else if ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm") {
        Language::Html
    } else if ext.eq_ignore_ascii_case("css") {
        Language::Css
    } else if ext.eq_ignore_ascii_case("dart") {
        Language::Dart
    } else if ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml") {
        Language::Yaml
    } else if ext.eq_ignore_ascii_case("toml") {
        Language::Toml
    } else if ext.eq_ignore_ascii_case("json") {
        Language::Json
    } else if ext.eq_ignore_ascii_case("sql") {
        Language::Sql
    } else {
        Language::Unknown
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::detect_language;
    use crate::types::Language;

    #[test]
    fn detects_known_and_unknown_extensions() {
        assert_eq!(detect_language(Path::new("src/main.rs")), Language::Rust);
        assert_eq!(
            detect_language(Path::new("web/App.TSX")),
            Language::TypeScript
        );
        assert_eq!(
            detect_language(Path::new("scripts/run.py")),
            Language::Python
        );
        assert_eq!(detect_language(Path::new("index.html")), Language::Html);
        assert_eq!(detect_language(Path::new("Cargo.toml")), Language::Toml);
        assert_eq!(detect_language(Path::new("README.md")), Language::Unknown);
        assert_eq!(detect_language(Path::new("Makefile")), Language::Unknown);
    }
}
