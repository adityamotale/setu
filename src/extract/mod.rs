//! Tree-sitter symbol, anchor, and import extraction dispatch.
//!
//! Supported languages route to their extractor; unsupported `Language` variants return an
//! empty `ExtractedFile` without error. `extract_batch_parallel` preserves input ordering.

mod c_cpp;
mod common;
mod config;
mod dart;
mod go;
mod html;
mod js_ts;
mod markdown;
mod python;
mod rust;
mod sql;
mod structured;
mod svelte_vue;

use crate::error::{Result, SetuError};
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language};

/// Extracts a single file using the language-specific extractor, if available.
pub(crate) fn extract_file(language: Language, path: &str, source: &[u8]) -> Result<ExtractedFile> {
    match language {
        Language::Rust => rust::RustExtractor.extract(path, source),
        Language::Python => python::PythonExtractor.extract(path, source),
        Language::JavaScript => js_ts::JsExtractor.extract(path, source),
        Language::TypeScript => js_ts::TsExtractor.extract(path, source),
        Language::Html => html::HtmlExtractor.extract(path, source),
        Language::Markdown => markdown::MarkdownExtractor.extract(path, source),
        Language::Env => config::EnvExtractor.extract(path, source),
        Language::Toml => config::TomlExtractor.extract(path, source),
        Language::Yaml => config::YamlExtractor.extract(path, source),
        Language::Json => config::JsonExtractor.extract(path, source),
        Language::Sql => sql::SqlExtractor.extract(path, source),
        Language::Go => go::GoExtractor.extract(path, source),
        Language::C => c_cpp::CExtractor.extract(path, source),
        Language::Cpp => c_cpp::CppExtractor.extract(path, source),
        Language::Dart => dart::DartExtractor.extract(path, source),
        Language::Svelte => svelte_vue::SvelteVueExtractor {
            lang: Language::Svelte,
        }
        .extract(path, source),
        Language::Vue => svelte_vue::SvelteVueExtractor {
            lang: Language::Vue,
        }
        .extract(path, source),
        Language::Shell => structured::ShellExtractor.extract(path, source),
        Language::Proto => structured::ProtoExtractor.extract(path, source),
        Language::Makefile => structured::MakefileExtractor.extract(path, source),
        _ => Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors: Vec::new(),
            imports: Vec::new(),
        }),
    }
}

fn extract_file_with_parser(
    parser: &mut tree_sitter::Parser,
    language: Language,
    path: &str,
    source: &[u8],
) -> Result<ExtractedFile> {
    match language {
        Language::Go => go::GoExtractor.extract_with_parser(parser, path, source),
        Language::C => c_cpp::CExtractor.extract_with_parser(parser, path, source),
        Language::Cpp => c_cpp::CppExtractor.extract_with_parser(parser, path, source),
        other => extract_file(other, path, source),
    }
}

pub(crate) fn extract_batch_parallel(
    items: &[(Language, String, Vec<u8>)],
) -> Vec<Result<ExtractedFile>> {
    if items.is_empty() {
        return Vec::new();
    }

    let workers = (std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        / 2)
    .clamp(1, 8)
    .min(items.len());

    let chunk_size = items.len().div_ceil(workers);
    let mut results = Vec::with_capacity(items.len());

    std::thread::scope(|scope| {
        let chunks: Vec<_> = items.chunks(chunk_size).collect();
        let handles: Vec<_> = chunks
            .iter()
            .copied()
            .map(|chunk| {
                scope.spawn(move || {
                    let mut parser = tree_sitter::Parser::new();
                    chunk
                        .iter()
                        .map(|(lang, path, src)| {
                            extract_file_with_parser(&mut parser, *lang, path, src)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();

        for (chunk, handle) in chunks.into_iter().zip(handles) {
            match handle.join() {
                Ok(chunk_res) => results.extend(chunk_res),
                Err(_) => {
                    for (_, path, _) in chunk {
                        results.push(Err(SetuError::Parse {
                            path: path.clone(),
                            message: "extractor worker thread panicked".to_string(),
                        }));
                    }
                }
            }
        }
    });

    results
}

#[cfg(test)]
mod tests {
    use super::extract_batch_parallel;
    use crate::types::Language;

    #[test]
    fn parallel_batch_preserves_order_and_handles_empty() {
        assert!(extract_batch_parallel(&[]).is_empty());

        let items = vec![
            (
                Language::Rust,
                "a.rs".to_string(),
                b"pub fn alpha() {}".to_vec(),
            ),
            (
                Language::Python,
                "b.py".to_string(),
                b"def beta():\n    pass".to_vec(),
            ),
            (
                Language::Html,
                "c.html".to_string(),
                b"<h1>Gamma</h1>".to_vec(),
            ),
        ];

        let out = extract_batch_parallel(&items);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].as_ref().expect("a").symbols[0].name, "alpha");
        assert_eq!(out[1].as_ref().expect("b").symbols[0].name, "beta");
        assert_eq!(out[2].as_ref().expect("c").anchors[0].text, "Gamma");
    }
}
