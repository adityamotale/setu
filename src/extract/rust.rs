//! Rust symbol and import extractor using `tree-sitter-rust`.
//!
//! Qualifies `impl` and `trait` methods as `Container::method`, captures leading `///` doc
//! comments across intervening attributes, and flags `#[test]` items and everything inside
//! `#[cfg(test)]` modules with `is_test = true`.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{extract_signature, node_text, path_is_test};
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language, RawSymbol, SymbolKind};

pub(crate) struct RustExtractor;

impl LanguageExtractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rs"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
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

        walk_node(
            tree.root_node(),
            source,
            None,
            file_is_test,
            &mut symbols,
            &mut imports,
        );

        Ok(ExtractedFile {
            symbols,
            anchors: Vec::new(),
            imports,
        })
    }
}

fn walk_node(
    node: Node<'_>,
    source: &[u8],
    container: Option<&str>,
    in_test_mod: bool,
    symbols: &mut Vec<RawSymbol>,
    imports: &mut Vec<String>,
) {
    let kind = node.kind();

    if kind == "use_declaration" {
        let text = node_text(node, source).trim();
        if !text.is_empty() {
            imports.push(text.to_string());
        }
        return;
    }

    if kind == "impl_item" {
        let type_name = node
            .child_by_field_name("type")
            .map(|n| node_text(n, source).trim().to_string())
            .filter(|s| !s.is_empty());
        let next_container = type_name.as_deref().or(container);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_node(child, source, next_container, in_test_mod, symbols, imports);
        }
        return;
    }

    if kind == "trait_item" {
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
                SymbolKind::Trait,
                in_test_mod || has_test_attr(node, source),
            ));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "declaration_list" {
                let mut inner_cursor = child.walk();
                for item in child.children(&mut inner_cursor) {
                    walk_node(item, source, Some(name), in_test_mod, symbols, imports);
                }
            }
        }
        return;
    }

    if kind == "mod_item" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let is_test = in_test_mod || has_cfg_test_attr(node, source);
        if !name.is_empty() {
            symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                SymbolKind::Module,
                is_test,
            ));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "declaration_list" {
                walk_node(child, source, None, is_test, symbols, imports);
            }
        }
        return;
    }

    let sym_kind = match kind {
        "function_item" => Some(if container.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        }),
        "function_signature_item" => Some(SymbolKind::Method),
        "struct_item" => Some(SymbolKind::Struct),
        "enum_item" => Some(SymbolKind::Enum),
        "type_item" => Some(SymbolKind::TypeAlias),
        "const_item" => Some(SymbolKind::Const),
        "static_item" => Some(SymbolKind::Static),
        "macro_definition" => Some(SymbolKind::Macro),
        _ => None,
    };

    if let Some(sym_kind) = sym_kind {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        if !name.is_empty() {
            let qualified = match (sym_kind, container) {
                (SymbolKind::Method, Some(owner)) => format!("{owner}::{name}"),
                _ => name.to_string(),
            };
            symbols.push(build_symbol(
                node,
                source,
                name,
                qualified,
                sym_kind,
                in_test_mod || has_test_attr(node, source),
            ));
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(child, source, container, in_test_mod, symbols, imports);
    }
}

fn build_symbol(
    node: Node<'_>,
    source: &[u8],
    name: &str,
    qualified_name: String,
    kind: SymbolKind,
    is_test: bool,
) -> RawSymbol {
    let is_public = has_pub_visibility(node, source);
    let docstring = extract_rust_doc_comment(node, source);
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

fn has_pub_visibility(node: Node<'_>, source: &[u8]) -> bool {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            return node_text(child, source).starts_with("pub");
        }
    }
    false
}

fn has_test_attr(node: Node<'_>, source: &[u8]) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "attribute_item" {
            if node_text(sib, source).contains("test") {
                return true;
            }
            prev = sib.prev_named_sibling();
        } else if sib.kind() == "line_comment" || sib.kind() == "block_comment" {
            prev = sib.prev_named_sibling();
        } else {
            break;
        }
    }
    false
}

fn has_cfg_test_attr(node: Node<'_>, source: &[u8]) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "attribute_item" {
            let text = node_text(sib, source);
            if text.contains("cfg") && text.contains("test") {
                return true;
            }
            prev = sib.prev_named_sibling();
        } else if sib.kind() == "line_comment" || sib.kind() == "block_comment" {
            prev = sib.prev_named_sibling();
        } else {
            break;
        }
    }
    false
}

fn extract_rust_doc_comment(node: Node<'_>, source: &[u8]) -> String {
    let mut lines = Vec::new();
    let mut prev = node.prev_named_sibling();

    while let Some(sib) = prev {
        if sib.kind() == "line_comment" {
            let text = node_text(sib, source).trim_start();
            if let Some(rest) = text.strip_prefix("///") {
                lines.push(rest.trim().to_string());
                prev = sib.prev_named_sibling();
                continue;
            }
            break;
        }
        if sib.kind() == "attribute_item" {
            prev = sib.prev_named_sibling();
            continue;
        }
        break;
    }

    lines.reverse();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::RustExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::SymbolKind;

    #[test]
    fn extracts_rust_symbols_docs_visibility_and_tests() {
        let src = r#"
use std::io;

// Regular comment must be ignored.
/// Greets a user.
/// Supports Unicode: नमस्ते
pub fn greet(name: &str) -> String {
    name.to_string()
}

pub struct Foo;
pub enum Bar { A }
pub trait Baz {
    fn run(&self);
}
pub const MAX: usize = 8;

impl Foo {
    pub fn bar(&self) {}
}

#[test]
fn unit_check() {}

#[cfg(test)]
mod tests {
    fn helper() {}
}
"#;
        let extracted = RustExtractor
            .extract("src/lib.rs", src.as_bytes())
            .expect("rust extract");

        assert_eq!(extracted.imports, vec!["use std::io;"]);

        let greet = extracted
            .symbols
            .iter()
            .find(|s| s.name == "greet")
            .expect("greet");
        assert_eq!(greet.kind, SymbolKind::Function);
        assert!(greet.is_public);
        assert!(!greet.is_test);
        assert_eq!(greet.docstring, "Greets a user.\nSupports Unicode: नमस्ते");

        let bar = extracted
            .symbols
            .iter()
            .find(|s| s.name == "bar")
            .expect("bar");
        assert_eq!(bar.kind, SymbolKind::Method);
        assert_eq!(bar.qualified_name, "Foo::bar");
        assert!(bar.is_public);

        let unit_check = extracted
            .symbols
            .iter()
            .find(|s| s.name == "unit_check")
            .expect("unit_check");
        assert!(unit_check.is_test);
        assert!(!unit_check.is_public);

        let helper = extracted
            .symbols
            .iter()
            .find(|s| s.name == "helper")
            .expect("helper");
        assert!(helper.is_test);

        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::Struct)
        );
        assert!(extracted.symbols.iter().any(|s| s.kind == SymbolKind::Enum));
        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::Trait)
        );
        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::Const)
        );
        assert!(
            extracted
                .symbols
                .iter()
                .any(|s| s.kind == SymbolKind::Module)
        );
    }

    #[test]
    fn handles_empty_and_malformed_rust() {
        let empty = RustExtractor.extract("empty.rs", b"").expect("empty");
        assert!(empty.symbols.is_empty());
        assert!(empty.imports.is_empty());

        let broken = RustExtractor
            .extract("broken.rs", b"pub fn oops( { let x = ;")
            .expect("broken must not error");
        let _ = broken.symbols.len();
    }
}
