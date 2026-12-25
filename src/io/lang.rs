//! Filename and extension-based language detection.
//!
//! Matching is ASCII case-insensitive. Special filenames (`Makefile`, `.env`, `.env.*`) are
//! checked before extensions because they may have no extension or an atypical one.

use std::path::Path;

use crate::types::Language;

/// Classifies `path` into a `Language`, returning `Language::Unknown` when unrecognized.
pub(crate) fn detect_language(path: &Path) -> Language {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.eq_ignore_ascii_case("makefile")
            || name.eq_ignore_ascii_case("gnumakefile")
            || name.eq_ignore_ascii_case("makefile.am")
            || name.eq_ignore_ascii_case("makefile.in")
        {
            return Language::Makefile;
        }
        if name.eq_ignore_ascii_case(".env")
            || name
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(".env."))
        {
            return Language::Env;
        }
    }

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
    } else if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") {
        Language::Markdown
    } else if ext.eq_ignore_ascii_case("go") {
        Language::Go
    } else if ext.eq_ignore_ascii_case("env") {
        Language::Env
    } else if ext.eq_ignore_ascii_case("sh")
        || ext.eq_ignore_ascii_case("bash")
        || ext.eq_ignore_ascii_case("zsh")
    {
        Language::Shell
    } else if ext.eq_ignore_ascii_case("svelte") {
        Language::Svelte
    } else if ext.eq_ignore_ascii_case("vue") {
        Language::Vue
    } else if ext.eq_ignore_ascii_case("proto") {
        Language::Proto
    } else if ext.eq_ignore_ascii_case("c") || ext.eq_ignore_ascii_case("h") {
        Language::C
    } else if ext.eq_ignore_ascii_case("cpp")
        || ext.eq_ignore_ascii_case("cc")
        || ext.eq_ignore_ascii_case("cxx")
        || ext.eq_ignore_ascii_case("hpp")
        || ext.eq_ignore_ascii_case("hh")
        || ext.eq_ignore_ascii_case("hxx")
    {
        Language::Cpp
    } else if ext.eq_ignore_ascii_case("mk") || ext.eq_ignore_ascii_case("am") {
        Language::Makefile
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
        assert_eq!(detect_language(Path::new("README.md")), Language::Markdown);
        assert_eq!(
            detect_language(Path::new("docs/guide.markdown")),
            Language::Markdown
        );
        assert_eq!(detect_language(Path::new("cmd/main.go")), Language::Go);
        assert_eq!(detect_language(Path::new("app.env")), Language::Env);
        assert_eq!(detect_language(Path::new(".env")), Language::Env);
        assert_eq!(detect_language(Path::new(".env.local")), Language::Env);
        assert_eq!(detect_language(Path::new(".env.example")), Language::Env);
        assert_eq!(detect_language(Path::new("build.sh")), Language::Shell);
        assert_eq!(detect_language(Path::new("init.bash")), Language::Shell);
        assert_eq!(detect_language(Path::new("env.zsh")), Language::Shell);
        assert_eq!(detect_language(Path::new("App.svelte")), Language::Svelte);
        assert_eq!(detect_language(Path::new("Page.vue")), Language::Vue);
        assert_eq!(detect_language(Path::new("api/v1.proto")), Language::Proto);
        assert_eq!(detect_language(Path::new("src/lib.c")), Language::C);
        assert_eq!(detect_language(Path::new("include/lib.h")), Language::C);
        assert_eq!(detect_language(Path::new("src/main.cpp")), Language::Cpp);
        assert_eq!(detect_language(Path::new("src/main.cc")), Language::Cpp);
        assert_eq!(detect_language(Path::new("src/main.cxx")), Language::Cpp);
        assert_eq!(detect_language(Path::new("src/main.hpp")), Language::Cpp);
        assert_eq!(detect_language(Path::new("src/main.hh")), Language::Cpp);
        assert_eq!(detect_language(Path::new("src/main.hxx")), Language::Cpp);
        assert_eq!(detect_language(Path::new("Makefile")), Language::Makefile);
        assert_eq!(
            detect_language(Path::new("GNUmakefile")),
            Language::Makefile
        );
        assert_eq!(detect_language(Path::new("makefile")), Language::Makefile);
        assert_eq!(detect_language(Path::new("rules.mk")), Language::Makefile);
        assert_eq!(
            detect_language(Path::new("Makefile.am")),
            Language::Makefile
        );
        assert_eq!(
            detect_language(Path::new("Makefile.in")),
            Language::Makefile
        );
        assert_eq!(detect_language(Path::new("build.am")), Language::Makefile);

        // Negative cases
        assert_eq!(detect_language(Path::new("Dockerfile")), Language::Unknown);
        assert_eq!(detect_language(Path::new("Cargo.lock")), Language::Unknown);
        assert_eq!(detect_language(Path::new("foo.swp")), Language::Unknown);
        assert_eq!(detect_language(Path::new("README")), Language::Unknown);
        assert_eq!(detect_language(Path::new("foo.bin")), Language::Unknown);
    }
}
