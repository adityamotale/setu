//! Go symbol, import, and high-signal anchor extractor using `tree-sitter-go`.
//!
//! Extracts functions, methods (qualified as `Receiver.Method` with pointer stripped), structs,
//! interfaces, type aliases, top-level constants, imports, leading `//` doc comments, and
//! route/env/error anchors.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{
    extract_signature, node_text, path_is_test, push_anchor, strip_quotes,
};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

pub(crate) struct GoExtractor;

impl GoExtractor {
    /// Extracts using a caller-owned `Parser` to avoid per-file parser allocation in batch runs.
    pub(crate) fn extract_with_parser(
        &self,
        parser: &mut Parser,
        path: &str,
        source: &[u8],
    ) -> Result<ExtractedFile> {
        parser
            .set_language(&tree_sitter_go::LANGUAGE.into())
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
        let mut ctx = WalkCtx {
            source,
            file_is_test: path_is_test(path) || path.ends_with("_test.go"),
            symbols: &mut symbols,
            anchors: &mut anchors,
            imports: &mut imports,
        };

        walk_top_level(tree.root_node(), &mut ctx);

        Ok(ExtractedFile {
            symbols,
            anchors,
            imports,
        })
    }
}

impl LanguageExtractor for GoExtractor {
    fn language(&self) -> Language {
        Language::Go
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["go"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        self.extract_with_parser(&mut parser, path, source)
    }
}

struct WalkCtx<'a> {
    source: &'a [u8],
    file_is_test: bool,
    symbols: &'a mut Vec<RawSymbol>,
    anchors: &'a mut Vec<RawAnchor>,
    imports: &'a mut Vec<String>,
}

const ROUTE_METHODS: &[&str] = &[
    "HandleFunc",
    "Handle",
    "GET",
    "POST",
    "PUT",
    "PATCH",
    "DELETE",
    "Get",
    "Post",
    "Put",
    "Patch",
    "Delete",
];

fn walk_top_level(root: Node<'_>, ctx: &mut WalkCtx<'_>) {
    let source = ctx.source;
    let mut cursor = root.walk();
    for node in root.children(&mut cursor) {
        match node.kind() {
            "import_declaration" => collect_imports(node, source, ctx.imports),
            "function_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| node_text(n, source))
                    .unwrap_or("");
                let owner = if !name.is_empty() {
                    let is_test = ctx.file_is_test
                        || name.starts_with("Test")
                        || name.starts_with("Benchmark");
                    let idx = ctx.symbols.len();
                    ctx.symbols.push(build_symbol(
                        node,
                        node,
                        source,
                        name,
                        name.to_string(),
                        SymbolKind::Function,
                        is_exported(name),
                        is_test,
                    ));
                    Some(idx)
                } else {
                    None
                };
                if let Some(body) = node.child_by_field_name("body") {
                    walk_anchors(body, owner, ctx);
                }
            }
            "method_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| node_text(n, source))
                    .unwrap_or("");
                let recv = receiver_type_name(node, source);
                let qualified = match recv {
                    Some(r) if !r.is_empty() && !name.is_empty() => format!("{r}.{name}"),
                    _ => name.to_string(),
                };
                let owner = if !name.is_empty() {
                    let idx = ctx.symbols.len();
                    ctx.symbols.push(build_symbol(
                        node,
                        node,
                        source,
                        name,
                        qualified,
                        SymbolKind::Method,
                        is_exported(name),
                        ctx.file_is_test,
                    ));
                    Some(idx)
                } else {
                    None
                };
                if let Some(body) = node.child_by_field_name("body") {
                    walk_anchors(body, owner, ctx);
                }
            }
            "type_declaration" => {
                let mut tcursor = node.walk();
                for child in node.children(&mut tcursor) {
                    if child.kind() != "type_spec" {
                        continue;
                    }
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| node_text(n, source))
                        .unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let kind = match child.child_by_field_name("type").map(|t| t.kind()) {
                        Some("struct_type") => SymbolKind::Struct,
                        Some("interface_type") => SymbolKind::Interface,
                        _ => SymbolKind::TypeAlias,
                    };
                    let doc_node = if child.prev_named_sibling().is_none() {
                        node
                    } else {
                        child
                    };
                    ctx.symbols.push(build_symbol(
                        child,
                        doc_node,
                        source,
                        name,
                        name.to_string(),
                        kind,
                        is_exported(name),
                        ctx.file_is_test,
                    ));
                }
            }
            "const_declaration" => {
                let mut ccursor = node.walk();
                for child in node.children(&mut ccursor) {
                    if child.kind() != "const_spec" {
                        continue;
                    }
                    let Some(name_node) = child.child_by_field_name("name") else {
                        continue;
                    };
                    let name = node_text(name_node, source);
                    if name.is_empty() {
                        continue;
                    }
                    let doc_node = if child.prev_named_sibling().is_none() {
                        node
                    } else {
                        child
                    };
                    ctx.symbols.push(build_symbol(
                        child,
                        doc_node,
                        source,
                        name,
                        name.to_string(),
                        SymbolKind::Const,
                        is_exported(name),
                        ctx.file_is_test,
                    ));
                }
            }
            _ => {}
        }
    }
}

fn collect_imports(node: Node<'_>, source: &[u8], imports: &mut Vec<String>) {
    if node.kind() == "import_spec" {
        if let Some(path_node) = node.child_by_field_name("path") {
            let p = strip_quotes(node_text(path_node, source));
            if !p.is_empty() {
                imports.push(p.to_string());
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_imports(child, source, imports);
    }
}

fn receiver_type_name<'a>(method_node: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    let params = method_node.child_by_field_name("receiver")?;
    let param = params.named_child(0)?;
    let ty = param.child_by_field_name("type")?;
    let raw = node_text(ty, source).trim();
    let stripped = raw.strip_prefix('*').unwrap_or(raw);
    let base = stripped.split('[').next().unwrap_or(stripped).trim();
    (!base.is_empty()).then_some(base)
}

fn is_exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

fn walk_anchors(node: Node<'_>, owner_sym: Option<usize>, ctx: &mut WalkCtx<'_>) {
    let source = ctx.source;
    if node.kind() == "call_expression"
        && let Some(func) = node.child_by_field_name("function")
        && let Some(args) = node.child_by_field_name("arguments")
        && let Some(first) = args.named_child(0)
        && is_string_literal(first)
    {
        let lit = strip_quotes(node_text(first, source));
        let line = first.start_position().row as u32;
        if func.kind() == "selector_expression" {
            let obj = func
                .child_by_field_name("operand")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            let field = func
                .child_by_field_name("field")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if obj == "os" && (field == "Getenv" || field == "LookupEnv") {
                push_anchor(ctx.anchors, owner_sym, AnchorScope::ConfigEnv, lit, line);
            } else if (obj == "errors" && field == "New") || (obj == "fmt" && field == "Errorf") {
                push_anchor(ctx.anchors, owner_sym, AnchorScope::ErrorMsg, lit, line);
            } else if ROUTE_METHODS.contains(&field) && lit.starts_with('/') {
                push_anchor(ctx.anchors, owner_sym, AnchorScope::Route, lit, line);
            }
        } else if node_text(func, source) == "HandleFunc" && lit.starts_with('/') {
            push_anchor(ctx.anchors, owner_sym, AnchorScope::Route, lit, line);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_anchors(child, owner_sym, ctx);
    }
}

fn is_string_literal(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "interpreted_string_literal" | "raw_string_literal"
    )
}

#[allow(clippy::too_many_arguments)]
fn build_symbol(
    node: Node<'_>,
    doc_node: Node<'_>,
    source: &[u8],
    name: &str,
    qualified_name: String,
    kind: SymbolKind,
    is_public: bool,
    is_test: bool,
) -> RawSymbol {
    let docstring = extract_go_doc(doc_node, source);
    let signature = extract_signature(node, source, b"{");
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

fn extract_go_doc(node: Node<'_>, source: &[u8]) -> String {
    let mut lines = Vec::new();
    let mut prev = node.prev_sibling();
    let mut expected_row = node.start_position().row;

    while let Some(sib) = prev {
        if sib.kind() != "comment" {
            break;
        }
        let end_row = sib.end_position().row;
        if end_row + 1 < expected_row {
            break;
        }
        let text = node_text(sib, source).trim();
        let Some(rest) = text.strip_prefix("//") else {
            break;
        };
        lines.push(rest.trim());
        expected_row = sib.start_position().row;
        prev = sib.prev_sibling();
    }

    lines.reverse();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::GoExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, RawAnchorOwner, SymbolKind};

    #[test]
    fn extracts_go_symbols_imports_docs_and_anchors() {
        let src = r#"
package billing

import (
    "errors"
    "fmt"
    "net/http"
    "os"
)

// DefaultPort configures the HTTP listener.
const DefaultPort = 8080

// Server handles billing requests.
type Server struct {
    addr string
}

type Store interface {
    Save() error
}

type UserID string

// Start boots the HTTP server.
func (s *Server) Start() error {
    secret := os.Getenv("API_SECRET")
    region, _ := os.LookupEnv("AWS_REGION")
    _ = region
    plain := "not an anchor"
    _ = plain
    http.HandleFunc("/api/invoices", s.handle)
    if secret == "" {
        return errors.New("missing api secret")
    }
    return fmt.Errorf("failed on %s", s.addr)
}

func (s *Server) handle(w http.ResponseWriter, r *http.Request) {}

func TestStart(t *testing.T) {}
func BenchmarkStart(b *testing.B) {}
"#;
        let out = GoExtractor
            .extract("pkg/billing/server.go", src.as_bytes())
            .expect("go extract");

        assert_eq!(out.imports, vec!["errors", "fmt", "net/http", "os"]);

        let c = out
            .symbols
            .iter()
            .find(|s| s.name == "DefaultPort")
            .expect("const");
        assert_eq!(c.kind, SymbolKind::Const);
        assert!(c.is_public);
        assert_eq!(c.docstring, "DefaultPort configures the HTTP listener.");

        let srv = out
            .symbols
            .iter()
            .find(|s| s.name == "Server")
            .expect("Server");
        assert_eq!(srv.kind, SymbolKind::Struct);
        assert!(srv.is_public);

        let store = out
            .symbols
            .iter()
            .find(|s| s.name == "Store")
            .expect("Store");
        assert_eq!(store.kind, SymbolKind::Interface);

        let alias = out
            .symbols
            .iter()
            .find(|s| s.name == "UserID")
            .expect("UserID");
        assert_eq!(alias.kind, SymbolKind::TypeAlias);

        let start_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "Start")
            .expect("Start");
        let start = &out.symbols[start_idx];
        assert_eq!(start.kind, SymbolKind::Method);
        assert_eq!(start.qualified_name, "Server.Start");
        assert!(start.is_public);
        assert_eq!(start.docstring, "Start boots the HTTP server.");

        let handle = out
            .symbols
            .iter()
            .find(|s| s.name == "handle")
            .expect("handle");
        assert_eq!(handle.qualified_name, "Server.handle");
        assert!(!handle.is_public);

        let test_fn = out
            .symbols
            .iter()
            .find(|s| s.name == "TestStart")
            .expect("TestStart");
        assert!(test_fn.is_test);
        let bench_fn = out
            .symbols
            .iter()
            .find(|s| s.name == "BenchmarkStart")
            .expect("BenchmarkStart");
        assert!(bench_fn.is_test);

        let has = |scope: AnchorScope, text: &str| {
            out.anchors.iter().any(|a| {
                a.scope == scope
                    && a.text == text
                    && a.owner == RawAnchorOwner::SymbolIndex(start_idx)
            })
        };
        assert!(has(AnchorScope::ConfigEnv, "API_SECRET"));
        assert!(has(AnchorScope::ConfigEnv, "AWS_REGION"));
        assert!(has(AnchorScope::Route, "/api/invoices"));
        assert!(has(AnchorScope::ErrorMsg, "missing api secret"));
        assert!(has(AnchorScope::ErrorMsg, "failed on %s"));

        // Negative: plain string literal must not be emitted.
        assert!(!out.anchors.iter().any(|a| a.text == "not an anchor"));
    }

    #[test]
    fn handles_empty_and_malformed_go() {
        let empty = GoExtractor.extract("empty.go", b"").expect("empty");
        assert!(empty.symbols.is_empty());

        let broken = GoExtractor
            .extract("broken.go", b"package p\nfunc Good() {}\nfunc Bad( {")
            .expect("malformed");
        assert!(broken.symbols.iter().any(|s| s.name == "Good"));
    }
}
