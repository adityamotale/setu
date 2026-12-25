//! Python symbol and import extractor using `tree-sitter-python`.
//!
//! Unwraps decorated definitions, qualifies class methods as `Class.method`, treats leading
//! underscore names as private, and extracts only the first body expression string as a
//! docstring.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{extract_signature, node_text, path_is_test, push_anchor};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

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
        let mut anchors = Vec::new();
        let mut imports = Vec::new();
        let file_is_test = path_is_test(path);

        walk_node(
            tree.root_node(),
            source,
            None,
            None,
            file_is_test,
            &mut symbols,
            &mut anchors,
            &mut imports,
        );

        Ok(ExtractedFile {
            symbols,
            anchors,
            imports,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_node(
    node: Node<'_>,
    source: &[u8],
    class_name: Option<&str>,
    owner_sym: Option<usize>,
    file_is_test: bool,
    symbols: &mut Vec<RawSymbol>,
    anchors: &mut Vec<RawAnchor>,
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
        let mut decorators = Vec::new();
        let mut target = None;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "decorator" {
                decorators.push(child);
            } else if child.kind() == "function_definition" || child.kind() == "class_definition" {
                target = Some(child);
            }
        }
        let target_sym = target.map(|_| symbols.len());
        if let Some(child) = target {
            walk_node(
                child,
                source,
                class_name,
                owner_sym,
                file_is_test,
                symbols,
                anchors,
                imports,
            );
        }
        for dec in decorators {
            extract_decorator_route_anchor(dec, source, target_sym, anchors);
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
        let next_sym = if !name.is_empty() {
            let is_test = file_is_test || name.starts_with("test_");
            let idx = symbols.len();
            symbols.push(build_symbol(
                node,
                source,
                name,
                qualified.clone(),
                SymbolKind::Class,
                is_test,
            ));
            Some(idx)
        } else {
            owner_sym
        };
        if let Some(body) = node.child_by_field_name("body") {
            let next_owner = if qualified.is_empty() {
                class_name
            } else {
                Some(qualified.as_str())
            };
            let mut cursor = body.walk();
            for child in body.children(&mut cursor) {
                walk_node(
                    child,
                    source,
                    next_owner,
                    next_sym,
                    file_is_test,
                    symbols,
                    anchors,
                    imports,
                );
            }
        }
        return;
    }

    if kind == "function_definition" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let next_sym = if !name.is_empty() {
            let (sym_kind, qualified) = match class_name {
                Some(owner) if !owner.is_empty() => (SymbolKind::Method, format!("{owner}.{name}")),
                _ => (SymbolKind::Function, name.to_string()),
            };
            let is_test = file_is_test || name.starts_with("test_");
            let idx = symbols.len();
            symbols.push(build_symbol(
                node, source, name, qualified, sym_kind, is_test,
            ));
            Some(idx)
        } else {
            owner_sym
        };
        if let Some(body) = node.child_by_field_name("body") {
            walk_anchors(body, source, next_sym, anchors);
        }
        return;
    }

    if matches!(kind, "expression_statement" | "raise_statement") {
        walk_anchors(node, source, owner_sym, anchors);
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(
            child,
            source,
            class_name,
            owner_sym,
            file_is_test,
            symbols,
            anchors,
            imports,
        );
    }
}

const PY_ROUTE_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "route"];

fn extract_decorator_route_anchor(
    dec_node: Node<'_>,
    source: &[u8],
    owner_sym: Option<usize>,
    anchors: &mut Vec<RawAnchor>,
) {
    let Some(call) = dec_node.named_child(0) else {
        return;
    };
    if call.kind() != "call" {
        return;
    }
    let Some(func) = call.child_by_field_name("function") else {
        return;
    };
    let is_route = if func.kind() == "attribute" {
        func.child_by_field_name("attribute")
            .is_some_and(|a| PY_ROUTE_METHODS.contains(&node_text(a, source)))
    } else {
        false
    };
    if !is_route {
        return;
    }
    if let Some(args) = call.child_by_field_name("arguments")
        && let Some(first) = args.named_child(0)
        && first.kind() == "string"
    {
        let lit = strip_python_quotes(node_text(first, source));
        if lit.starts_with('/') {
            push_anchor(
                anchors,
                owner_sym,
                AnchorScope::Route,
                lit,
                first.start_position().row as u32,
            );
        }
    }
}

fn walk_anchors(
    node: Node<'_>,
    source: &[u8],
    owner_sym: Option<usize>,
    anchors: &mut Vec<RawAnchor>,
) {
    let kind = node.kind();

    match kind {
        "call" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(args) = node.child_by_field_name("arguments")
                && let Some(first) = args.named_child(0)
                && first.kind() == "string"
            {
                let func_text = node_text(func, source);
                let lit = strip_python_quotes(node_text(first, source));
                let line = first.start_position().row as u32;
                if (func_text == "path" || func_text.ends_with(".path")) && lit.starts_with('/') {
                    push_anchor(anchors, owner_sym, AnchorScope::Route, lit, line);
                } else if matches!(func_text, "os.getenv" | "os.environ.get") {
                    push_anchor(anchors, owner_sym, AnchorScope::ConfigEnv, lit, line);
                }
            }
        }
        "subscript" => {
            if let Some(val) = node.child_by_field_name("value")
                && node_text(val, source) == "os.environ"
                && let Some(sub) = node.child_by_field_name("subscript")
                && sub.kind() == "string"
            {
                let key = strip_python_quotes(node_text(sub, source));
                push_anchor(
                    anchors,
                    owner_sym,
                    AnchorScope::ConfigEnv,
                    key,
                    sub.start_position().row as u32,
                );
                return;
            }
        }
        "raise_statement" => {
            if let Some(call) = node.named_child(0)
                && call.kind() == "call"
                && let Some(func) = call.child_by_field_name("function")
                && let Some(args) = call.child_by_field_name("arguments")
            {
                let func_text = node_text(func, source);
                let short = func_text.rsplit('.').next().unwrap_or(func_text);
                if short == "HTTPException" {
                    let mut cursor = args.walk();
                    for arg in args.named_children(&mut cursor) {
                        if arg.kind() == "keyword_argument"
                            && let Some(name) = arg.child_by_field_name("name")
                            && node_text(name, source) == "detail"
                            && let Some(val) = arg.child_by_field_name("value")
                            && let Some(msg) = extract_python_string_value(val, source)
                        {
                            push_anchor(
                                anchors,
                                owner_sym,
                                AnchorScope::ErrorMsg,
                                &msg,
                                val.start_position().row as u32,
                            );
                            break;
                        }
                    }
                } else if short.ends_with("Error")
                    && let Some(first) = args.named_child(0)
                    && let Some(msg) = extract_python_string_value(first, source)
                {
                    push_anchor(
                        anchors,
                        owner_sym,
                        AnchorScope::ErrorMsg,
                        &msg,
                        first.start_position().row as u32,
                    );
                }
            }
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_anchors(child, source, owner_sym, anchors);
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

fn extract_python_string_value(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "string" => Some(strip_python_quotes(node_text(node, source)).to_string()),
        "concatenated_string" => {
            let mut out = String::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "string" {
                    let part = strip_python_quotes(node_text(child, source));
                    if !part.is_empty() {
                        if !out.is_empty() {
                            out.push(' ');
                        }
                        out.push_str(part);
                    }
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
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
    use crate::types::{AnchorScope, RawAnchorOwner, SymbolKind};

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

    #[test]
    fn extracts_high_signal_python_anchors_and_rejects_ordinary_strings() {
        let src = r#"
@app.get("/api/orders")
def get_orders():
    plain = "just a normal string"
    db = os.getenv("DATABASE_URL")
    secret = os.environ["SECRET_KEY"]
    if not db or not secret:
        raise RuntimeError("missing order config")
    raise HTTPException(status_code=404, detail="order not found")

def urls():
    path("/healthz", health_view)
"#;
        let extracted = PythonExtractor
            .extract("app/orders.py", src.as_bytes())
            .expect("python anchor extract");

        let orders_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "get_orders")
            .expect("get_orders");
        let urls_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "urls")
            .expect("urls");

        let has = |scope: AnchorScope, text: &str, owner: RawAnchorOwner| {
            extracted
                .anchors
                .iter()
                .any(|a| a.scope == scope && a.text == text && a.owner == owner)
        };

        assert!(has(
            AnchorScope::Route,
            "/api/orders",
            RawAnchorOwner::SymbolIndex(orders_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "DATABASE_URL",
            RawAnchorOwner::SymbolIndex(orders_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "SECRET_KEY",
            RawAnchorOwner::SymbolIndex(orders_idx)
        ));
        assert!(has(
            AnchorScope::ErrorMsg,
            "missing order config",
            RawAnchorOwner::SymbolIndex(orders_idx)
        ));
        assert!(has(
            AnchorScope::ErrorMsg,
            "order not found",
            RawAnchorOwner::SymbolIndex(orders_idx)
        ));
        assert!(has(
            AnchorScope::Route,
            "/healthz",
            RawAnchorOwner::SymbolIndex(urls_idx)
        ));

        assert!(
            !extracted
                .anchors
                .iter()
                .any(|a| a.text.contains("just a normal string"))
        );
    }

    #[test]
    fn extracts_multiline_concatenated_error_strings() {
        let src = r#"
def handle():
    raise FastAPIError(
        "Response not awaited. There's a high chance that the "
        "application code is raising an exception."
    )
"#;
        let extracted = PythonExtractor
            .extract("app/routing.py", src.as_bytes())
            .expect("python concat error");
        let handle_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "handle")
            .expect("handle");
        assert!(extracted.anchors.iter().any(|a| {
            a.scope == AnchorScope::ErrorMsg
                && a.owner == RawAnchorOwner::SymbolIndex(handle_idx)
                && a.text.contains("Response not awaited.")
                && a.text.contains("application code is raising")
        }));
    }
}
