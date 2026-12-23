//! JavaScript, JSX, TypeScript, and TSX symbol/import extractor.
//!
//! Selects the TSX grammar for `.tsx` paths and promotes uppercase arrow/function expressions
//! in `.jsx`/`.tsx` files to `SymbolKind::Component`. Only leading `/** ... */` JSDoc comments
//! are attached as docstrings.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{extract_signature, node_text, path_is_test};
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language, RawSymbol, SymbolKind};

pub(crate) struct JsExtractor;
pub(crate) struct TsExtractor;

impl LanguageExtractor for JsExtractor {
    fn language(&self) -> Language {
        Language::JavaScript
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["js", "mjs", "cjs", "jsx"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        extract_with_language(path, source, tree_sitter_javascript::LANGUAGE.into())
    }
}

impl LanguageExtractor for TsExtractor {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["ts", "mts", "cts", "tsx"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let lang = if path
            .get(path.len().saturating_sub(4)..)
            .is_some_and(|s| s.eq_ignore_ascii_case(".tsx"))
        {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        };
        extract_with_language(path, source, lang)
    }
}

fn extract_with_language(
    path: &str,
    source: &[u8],
    language: tree_sitter::Language,
) -> Result<ExtractedFile> {
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|err| SetuError::Parse {
            path: path.to_string(),
            message: err.to_string(),
        })?;

    let Some(tree) = parser.parse(source, None) else {
        return Err(SetuError::Parse {
            path: path.to_string(),
            message: "tree-sitter returned no syntax tree".to_string(),
        });
    };

    let mut symbols = Vec::new();
    let mut imports = Vec::new();
    let file_is_test = path_is_test(path);
    let is_jsx_like = path
        .get(path.len().saturating_sub(4)..)
        .is_some_and(|s| s.eq_ignore_ascii_case(".jsx") || s.eq_ignore_ascii_case(".tsx"));

    walk_node(
        tree.root_node(),
        source,
        None,
        false,
        file_is_test,
        is_jsx_like,
        &mut symbols,
        &mut imports,
    );

    Ok(ExtractedFile {
        symbols,
        anchors: Vec::new(),
        imports,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_node(
    node: Node<'_>,
    source: &[u8],
    class_name: Option<&str>,
    is_exported: bool,
    file_is_test: bool,
    is_jsx_like: bool,
    symbols: &mut Vec<RawSymbol>,
    imports: &mut Vec<String>,
) {
    let kind = node.kind();

    if kind == "import_statement" {
        if let Some(src_node) = node.child_by_field_name("source") {
            let text = node_text(src_node, source)
                .trim()
                .trim_matches(|c| c == '"' || c == '\'');
            if !text.is_empty() {
                imports.push(text.to_string());
            }
        }
        return;
    }

    if kind == "export_statement" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_node(
                child,
                source,
                class_name,
                true,
                file_is_test,
                is_jsx_like,
                symbols,
                imports,
            );
        }
        return;
    }

    if kind == "class_declaration" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        if !name.is_empty() {
            symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                SymbolKind::Class,
                is_exported,
                file_is_test,
            ));
        }
        if let Some(body) = node.child_by_field_name("body") {
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                walk_node(
                    child,
                    source,
                    Some(name),
                    false,
                    file_is_test,
                    is_jsx_like,
                    symbols,
                    imports,
                );
            }
        }
        return;
    }

    if kind == "method_definition" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        if !name.is_empty() {
            let qualified = match class_name {
                Some(owner) if !owner.is_empty() => format!("{owner}.{name}"),
                _ => name.to_string(),
            };
            symbols.push(build_symbol(
                node,
                source,
                name,
                qualified,
                SymbolKind::Method,
                false,
                file_is_test,
            ));
        }
        return;
    }

    if kind == "lexical_declaration" || kind == "variable_declaration" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "variable_declarator" {
                continue;
            }
            let Some(val) = child.child_by_field_name("value") else {
                continue;
            };
            if val.kind() != "arrow_function" && val.kind() != "function_expression" {
                continue;
            }
            let name = child
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if !name.is_empty() {
                let starts_upper = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                let sym_kind = if is_jsx_like && starts_upper {
                    SymbolKind::Component
                } else {
                    SymbolKind::Function
                };
                symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    name.to_string(),
                    sym_kind,
                    is_exported,
                    file_is_test,
                ));
            }
        }
        return;
    }

    let sym_kind = match kind {
        "function_declaration" => Some(SymbolKind::Function),
        "interface_declaration" => Some(SymbolKind::Interface),
        "type_alias_declaration" => Some(SymbolKind::TypeAlias),
        "enum_declaration" => Some(SymbolKind::Enum),
        _ => None,
    };

    if let Some(sym_kind) = sym_kind {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        if !name.is_empty() {
            symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                sym_kind,
                is_exported,
                file_is_test,
            ));
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(
            child,
            source,
            class_name,
            false,
            file_is_test,
            is_jsx_like,
            symbols,
            imports,
        );
    }
}

fn build_symbol(
    node: Node<'_>,
    source: &[u8],
    name: &str,
    qualified_name: String,
    kind: SymbolKind,
    is_public: bool,
    is_test: bool,
) -> RawSymbol {
    let doc_node = node
        .parent()
        .filter(|p| p.kind() == "export_statement")
        .unwrap_or(node);
    let docstring = extract_jsdoc(doc_node, source);
    let signature = extract_signature(node, source, b"{;");

    RawSymbol {
        name: name.to_string(),
        qualified_name,
        kind,
        start_line: node.start_position().row as u32,
        end_line: node.end_position().row as u32,
        start_byte: node.start_byte() as u32,
        end_byte: node.end_byte() as u32,
        signature,
        docstring,
        is_test,
        is_public,
    }
}

fn extract_jsdoc(node: Node<'_>, source: &[u8]) -> String {
    let Some(prev) = node.prev_named_sibling() else {
        return String::new();
    };
    if prev.kind() != "comment" {
        return String::new();
    }
    let text = node_text(prev, source).trim();
    let Some(inner) = text.strip_prefix("/**").and_then(|s| s.strip_suffix("*/")) else {
        return String::new();
    };
    inner
        .lines()
        .map(|l| l.trim().trim_start_matches('*').trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::{JsExtractor, TsExtractor};
    use crate::traits::LanguageExtractor;
    use crate::types::SymbolKind;

    #[test]
    fn extracts_ts_tsx_symbols_components_and_jsdoc() {
        let src = r#"
import React from "react";

/** Renders a card. */
export const Card = () => <div />;

// regular comment ignored
const helper = () => 42;

export interface Props {
    title: string;
}

export type Id = string;
export enum Role { Admin, User }

export class Service {
    fetch() {}
}
"#;
        let extracted = TsExtractor
            .extract("src/Card.tsx", src.as_bytes())
            .expect("tsx extract");

        assert_eq!(extracted.imports, vec!["react"]);

        let card = extracted
            .symbols
            .iter()
            .find(|s| s.name == "Card")
            .expect("Card");
        assert_eq!(card.kind, SymbolKind::Component);
        assert!(card.is_public);
        assert_eq!(card.docstring, "Renders a card.");

        let helper = extracted
            .symbols
            .iter()
            .find(|s| s.name == "helper")
            .expect("helper");
        assert_eq!(helper.kind, SymbolKind::Function);
        assert!(!helper.is_public);
        assert_eq!(helper.docstring, "");

        let fetch = extracted
            .symbols
            .iter()
            .find(|s| s.name == "fetch")
            .expect("fetch");
        assert_eq!(fetch.kind, SymbolKind::Method);
        assert_eq!(fetch.qualified_name, "Service.fetch");

        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::Interface)
        );
        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::TypeAlias)
        );
        assert!(extracted.symbols.iter().any(|s| s.kind == SymbolKind::Enum));
    }

    #[test]
    fn handles_js_empty_and_malformed() {
        let empty = JsExtractor.extract("empty.js", b"").expect("empty");
        assert!(empty.symbols.is_empty());

        let broken = JsExtractor
            .extract("broken.js", b"export function oops( {")
            .expect("broken must not error");
        let _ = broken.symbols.len();
    }
}
