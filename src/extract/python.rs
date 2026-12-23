//! Python symbol and import extractor using `tree-sitter-python`.
//!
//! Unwraps decorated definitions, qualifies class methods as `Class.method`, treats leading
//! underscore names as private, and extracts only the first body expression string as a
//! docstring.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{extract_signature, node_text, path_is_test};
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language, RawSymbol, SymbolKind};

pub(crate) struct PythonExtractor;

impl LanguageExtractor for PythonExtractor {
    fn language(&self) -> Language {
        Language::Python
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["py", "pyi"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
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
    class_name: Option<&str>,
    file_is_test: bool,
    symbols: &mut Vec<RawSymbol>,
    imports: &mut Vec<String>,
) {
    let kind = node.kind();

    if kind == "import_statement" || kind == "import_from_statement" {
        let text = node_text(node, source).trim();
        if !text.is_empty() {
            imports.push(text.to_string());
        }
        return;
    }

    if kind == "decorated_definition" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "function_definition" || child.kind() == "class_definition" {
                walk_node(child, source, class_name, file_is_test, symbols, imports);
            }
        }
        return;
    }

    if kind == "class_definition" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let qualified = match class_name {
            Some(parent) if !parent.is_empty() && !name.is_empty() => format!("{parent}.{name}"),
            _ => name.to_string(),
        };
        if !name.is_empty() {
            let is_test = file_is_test || name.starts_with("test_");
            symbols.push(build_symbol(
                node,
                source,
                name,
                qualified.clone(),
                SymbolKind::Class,
                is_test,
            ));
        }
        if let Some(body) = node.child_by_field_name("body") {
            let next_owner = if qualified.is_empty() {
                class_name
            } else {
                Some(qualified.as_str())
            };
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                walk_node(child, source, next_owner, file_is_test, symbols, imports);
            }
        }
        return;
    }

    if kind == "function_definition" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        if !name.is_empty() {
            let (sym_kind, qualified) = match class_name {
                Some(owner) if !owner.is_empty() => (SymbolKind::Method, format!("{owner}.{name}")),
                _ => (SymbolKind::Function, name.to_string()),
            };
            let is_test = file_is_test || name.starts_with("test_");
            symbols.push(build_symbol(
                node, source, name, qualified, sym_kind, is_test,
            ));
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(child, source, class_name, file_is_test, symbols, imports);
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
    let docstring = extract_docstring(node, source);
    let signature = extract_signature(node, source, b":");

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
        is_public: !name.starts_with('_'),
    }
}

fn extract_docstring(node: Node<'_>, source: &[u8]) -> String {
    let Some(body) = node.child_by_field_name("body") else {
        return String::new();
    };
    let Some(first) = body.named_child(0) else {
        return String::new();
    };
    if first.kind() != "expression_statement" {
        return String::new();
    }
    let Some(str_node) = first.named_child(0) else {
        return String::new();
    };
    if str_node.kind() != "string" {
        return String::new();
    }
    strip_python_quotes(node_text(str_node, source)).to_string()
}

fn strip_python_quotes(raw: &str) -> &str {
    let mut trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let mut prefix_len = 0;
    while prefix_len < 2 && prefix_len < bytes.len() {
        match bytes[prefix_len].to_ascii_lowercase() {
            b'r' | b'u' | b'b' | b'f' => prefix_len += 1,
            _ => break,
        }
    }
    if prefix_len > 0
        && bytes
            .get(prefix_len)
            .is_some_and(|&b| b == b'"' || b == b'\'')
    {
        trimmed = &trimmed[prefix_len..];
    }
    for delim in ["\"\"\"", "'''", "\"", "'"] {
        if let Some(inner) = trimmed
            .strip_prefix(delim)
            .and_then(|s| s.strip_suffix(delim))
        {
            return inner.trim();
        }
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::PythonExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::SymbolKind;

    #[test]
    fn extracts_python_classes_methods_decorators_and_docstrings() {
        let src = r#"
import os
from typing import Optional

def greet(name: str) -> str:
    """Return a greeting."""
    return name

def _internal():
    x = 1
    "not a docstring"
    return x

class Auth:
    """Handles auth."""
    @staticmethod
    def login(user: str) -> bool:
        return True

def test_login():
    assert Auth.login("a")
"#;
        let extracted = PythonExtractor
            .extract("app/auth.py", src.as_bytes())
            .expect("python extract");

        assert_eq!(extracted.imports.len(), 2);

        let greet = extracted
            .symbols
            .iter()
            .find(|s| s.name == "greet")
            .expect("greet");
        assert_eq!(greet.docstring, "Return a greeting.");
        assert!(greet.is_public);
        assert!(!greet.is_test);

        let internal = extracted
            .symbols
            .iter()
            .find(|s| s.name == "_internal")
            .expect("_internal");
        assert!(!internal.is_public);
        assert_eq!(internal.docstring, "");

        let login = extracted
            .symbols
            .iter()
            .find(|s| s.name == "login")
            .expect("login");
        assert_eq!(login.kind, SymbolKind::Method);
        assert_eq!(login.qualified_name, "Auth.login");

        let test_login = extracted
            .symbols
            .iter()
            .find(|s| s.name == "test_login")
            .expect("test_login");
        assert!(test_login.is_test);
    }

    #[test]
    fn handles_empty_and_malformed_python() {
        let empty = PythonExtractor.extract("empty.py", b"").expect("empty");
        assert!(empty.symbols.is_empty());

        let broken = PythonExtractor
            .extract(
                "broken.py",
                b"def oops(:\n    pass\n\ndef valid_sibling():\n    return 1\n",
            )
            .expect("broken must not error");
        assert!(broken.symbols.iter().any(|s| s.name == "valid_sibling"));
    }

    #[test]
    fn handles_raw_docstrings_nested_classes_and_test_data_negative() {
        let src = r#"
class TestData:
    r"""Raw docstring \n kept."""
    pass

class Outer:
    class Inner:
        def run(self):
            pass
"#;
        let extracted = PythonExtractor
            .extract("src/models.py", src.as_bytes())
            .expect("python extract");

        let test_data = extracted
            .symbols
            .iter()
            .find(|s| s.name == "TestData")
            .expect("TestData");
        assert!(!test_data.is_test);
        assert_eq!(test_data.docstring, r"Raw docstring \n kept.");

        let inner = extracted
            .symbols
            .iter()
            .find(|s| s.name == "Inner")
            .expect("Inner");
        assert_eq!(inner.qualified_name, "Outer.Inner");

        let run = extracted
            .symbols
            .iter()
            .find(|s| s.name == "run")
            .expect("run");
        assert_eq!(run.qualified_name, "Outer.Inner.run");
    }
}
