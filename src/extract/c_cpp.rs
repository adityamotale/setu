//! C and C++ symbol, include, and `getenv` anchor extractor.
//!
//! Uses `tree-sitter-c` for `.c`/`.h` and `tree-sitter-cpp` for C++ extensions.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{
    extract_signature, node_text, path_is_test, push_anchor, strip_quotes,
};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

pub(crate) struct CExtractor;
pub(crate) struct CppExtractor;

impl CExtractor {
    /// Extracts C source using a caller-owned `Parser`.
    pub(crate) fn extract_with_parser(
        &self,
        parser: &mut Parser,
        path: &str,
        source: &[u8],
    ) -> Result<ExtractedFile> {
        extract_with_language(parser, tree_sitter_c::LANGUAGE.into(), path, source)
    }
}

impl CppExtractor {
    /// Extracts C++ source using a caller-owned `Parser`.
    pub(crate) fn extract_with_parser(
        &self,
        parser: &mut Parser,
        path: &str,
        source: &[u8],
    ) -> Result<ExtractedFile> {
        extract_with_language(parser, tree_sitter_cpp::LANGUAGE.into(), path, source)
    }
}

impl LanguageExtractor for CExtractor {
    fn language(&self) -> Language {
        Language::C
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["c", "h"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        self.extract_with_parser(&mut parser, path, source)
    }
}

impl LanguageExtractor for CppExtractor {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["cc", "cpp", "cxx", "hpp", "hh", "hxx"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        self.extract_with_parser(&mut parser, path, source)
    }
}

struct WalkCtx<'a> {
    source: &'a [u8],
    file_is_test: bool,
    is_header: bool,
    symbols: &'a mut Vec<RawSymbol>,
    anchors: &'a mut Vec<RawAnchor>,
    imports: &'a mut Vec<String>,
}

fn is_header_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".h")
        || lower.ends_with(".hpp")
        || lower.ends_with(".hh")
        || lower.ends_with(".hxx")
}

fn extract_with_language(
    parser: &mut Parser,
    language: tree_sitter::Language,
    path: &str,
    source: &[u8],
) -> Result<ExtractedFile> {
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
    let mut anchors = Vec::new();
    let mut imports = Vec::new();
    let mut ctx = WalkCtx {
        source,
        file_is_test: path_is_test(path),
        is_header: is_header_path(path),
        symbols: &mut symbols,
        anchors: &mut anchors,
        imports: &mut imports,
    };

    walk_node(tree.root_node(), None, false, &mut ctx);

    Ok(ExtractedFile {
        symbols,
        anchors,
        imports,
    })
}

fn walk_node(node: Node<'_>, scope: Option<&str>, in_type_body: bool, ctx: &mut WalkCtx<'_>) {
    let source = ctx.source;
    let kind = node.kind();

    match kind {
        "preproc_include" => {
            if let Some(path_node) = node.child_by_field_name("path") {
                let raw = node_text(path_node, source).trim();
                let cleaned = raw
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .unwrap_or_else(|| strip_quotes(raw));
                if !cleaned.is_empty() {
                    ctx.imports.push(cleaned.to_string());
                }
            }
        }
        "namespace_definition" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            let next_scope = if !name.is_empty() {
                let qualified = qualify(scope, name);
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    qualified.clone(),
                    SymbolKind::Module,
                    true,
                    ctx.file_is_test,
                ));
                Some(qualified)
            } else {
                scope.map(str::to_string)
            };
            if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for child in body.children(&mut cursor) {
                    walk_node(child, next_scope.as_deref(), false, ctx);
                }
            }
        }
        "class_specifier" | "struct_specifier" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            let body = node.child_by_field_name("body");
            if !name.is_empty() && body.is_some() {
                let qualified = qualify(scope, name);
                let sym_kind = if kind == "class_specifier" {
                    SymbolKind::Class
                } else {
                    SymbolKind::Struct
                };
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    qualified.clone(),
                    sym_kind,
                    true,
                    ctx.file_is_test,
                ));
                if let Some(body_node) = body {
                    let mut cursor = body_node.walk();
                    for child in body_node.children(&mut cursor) {
                        walk_node(child, Some(&qualified), true, ctx);
                    }
                }
            }
        }
        "enum_specifier" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if !name.is_empty() && node.child_by_field_name("body").is_some() {
                let qualified = qualify(scope, name);
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    qualified,
                    SymbolKind::Enum,
                    true,
                    ctx.file_is_test,
                ));
            }
        }
        "type_definition" => {
            if let Some(decl) = node.child_by_field_name("declarator") {
                let name = extract_declarator_name(decl, source);
                if !name.is_empty() {
                    let qualified = qualify(scope, &name);
                    ctx.symbols.push(build_symbol(
                        node,
                        source,
                        &name,
                        qualified,
                        SymbolKind::TypeAlias,
                        true,
                        ctx.file_is_test,
                    ));
                }
            }
        }
        "alias_declaration" => {
            let name = node
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if !name.is_empty() {
                let qualified = qualify(scope, name);
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    qualified,
                    SymbolKind::TypeAlias,
                    true,
                    ctx.file_is_test,
                ));
            }
        }
        "declaration" => {
            if ctx.is_header
                && let Some(decl) = node.child_by_field_name("declarator")
            {
                let (name, is_qualified) = extract_fn_name(decl, source);
                if !name.is_empty() {
                    let short = name.rsplit("::").next().unwrap_or(&name);
                    let qualified = if is_qualified {
                        name.clone()
                    } else {
                        qualify(scope, short)
                    };
                    let sym_kind = if is_qualified || in_type_body {
                        SymbolKind::Method
                    } else {
                        SymbolKind::Function
                    };
                    ctx.symbols.push(build_symbol(
                        node,
                        source,
                        short,
                        qualified,
                        sym_kind,
                        true,
                        ctx.file_is_test,
                    ));
                }
            }
        }
        "function_definition" => {
            let (name, is_qualified) = node
                .child_by_field_name("declarator")
                .map(|d| extract_fn_name(d, source))
                .unwrap_or_default();
            let owner = if !name.is_empty() {
                let short = name.rsplit("::").next().unwrap_or(&name);
                let qualified = if is_qualified {
                    name.clone()
                } else {
                    qualify(scope, short)
                };
                let sym_kind = if is_qualified || in_type_body {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                };
                let idx = ctx.symbols.len();
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    short,
                    qualified,
                    sym_kind,
                    true,
                    ctx.file_is_test,
                ));
                Some(idx)
            } else {
                None
            };
            if let Some(body) = node.child_by_field_name("body") {
                walk_anchors(body, owner, ctx);
                // Recover subsequent top-level definitions swallowed by `#ifdef` brace mismatches.
                if body.has_error() {
                    let mut cursor = body.walk();
                    for child in body.children(&mut cursor) {
                        walk_node(child, scope, in_type_body, ctx);
                    }
                }
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                walk_node(child, scope, in_type_body, ctx);
            }
        }
    }
}

fn qualify(scope: Option<&str>, name: &str) -> String {
    match scope {
        Some(s) if !s.is_empty() => format!("{s}::{name}"),
        _ => name.to_string(),
    }
}

fn extract_declarator_name(node: Node<'_>, source: &[u8]) -> String {
    match node.kind() {
        "type_identifier" | "identifier" | "field_identifier" | "primitive_type" => {
            node_text(node, source).to_string()
        }
        "qualified_identifier" => node_text(node, source).to_string(),
        _ => node
            .child_by_field_name("declarator")
            .map(|inner| extract_declarator_name(inner, source))
            .unwrap_or_default(),
    }
}

fn extract_fn_name(decl: Node<'_>, source: &[u8]) -> (String, bool) {
    match decl.kind() {
        "function_declarator" => {
            if let Some(inner) = decl.child_by_field_name("declarator") {
                let name = extract_declarator_name(inner, source);
                let is_qual = name.contains("::");
                return (name, is_qual);
            }
            (String::new(), false)
        }
        _ => {
            if let Some(inner) = decl.child_by_field_name("declarator") {
                return extract_fn_name(inner, source);
            }
            (String::new(), false)
        }
    }
}

fn is_c_error_call(callee: &str) -> bool {
    let short = callee.rsplit("::").next().unwrap_or(callee);
    let lower = short.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "error" | "perror" | "die" | "fatal" | "panic" | "warn" | "warnx" | "err" | "errx"
    ) || lower.contains("invalid_with_msg")
        || lower.ends_with("_error")
        || lower.ends_with("_fatal")
}

fn unwrap_c_string_literal<'a>(node: Node<'_>, source: &'a [u8]) -> Option<(&'a str, u32)> {
    match node.kind() {
        "string_literal" => Some((
            strip_quotes(node_text(node, source)),
            node.start_position().row as u32,
        )),
        "call_expression" => {
            let args = node.child_by_field_name("arguments")?;
            let first = args.named_child(0)?;
            unwrap_c_string_literal(first, source)
        }
        _ => None,
    }
}

fn walk_anchors(node: Node<'_>, owner_sym: Option<usize>, ctx: &mut WalkCtx<'_>) {
    let source = ctx.source;
    if node.kind() == "call_expression"
        && let Some(func) = node.child_by_field_name("function")
        && let Some(args) = node.child_by_field_name("arguments")
    {
        let callee = node_text(func, source).trim();
        if (callee == "getenv" || callee == "std::getenv")
            && let Some(first) = args.named_child(0)
            && first.kind() == "string_literal"
        {
            let key = strip_quotes(node_text(first, source));
            push_anchor(
                ctx.anchors,
                owner_sym,
                AnchorScope::ConfigEnv,
                key,
                first.start_position().row as u32,
            );
        } else if callee == "fprintf"
            && let Some(stream) = args.named_child(0)
            && node_text(stream, source).trim() == "stderr"
            && let Some(fmt) = args.named_child(1)
            && let Some((msg, line)) = unwrap_c_string_literal(fmt, source)
        {
            push_anchor(ctx.anchors, owner_sym, AnchorScope::ErrorMsg, msg, line);
        } else if is_c_error_call(callee)
            && let Some(first) = args.named_child(0)
            && let Some((msg, line)) = unwrap_c_string_literal(first, source)
        {
            push_anchor(ctx.anchors, owner_sym, AnchorScope::ErrorMsg, msg, line);
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_anchors(child, owner_sym, ctx);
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
    let docstring = extract_c_doc(node, source);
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

fn extract_c_doc(node: Node<'_>, source: &[u8]) -> String {
    let mut lines = Vec::new();
    let mut prev = node.prev_sibling();
    let mut expected_row = node.start_position().row;

    while let Some(sib) = prev {
        if sib.kind() != "comment" {
            break;
        }
        if sib.end_position().row + 1 < expected_row {
            break;
        }
        let text = node_text(sib, source).trim();
        if let Some(rest) = text.strip_prefix("//") {
            lines.push(rest.trim().to_string());
        } else if let Some(inner) = text.strip_prefix("/*").and_then(|s| s.strip_suffix("*/")) {
            let block: Vec<String> = inner
                .lines()
                .map(|l| l.trim().trim_start_matches('*').trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
            lines.extend(block.into_iter().rev());
        } else {
            break;
        }
        expected_row = sib.start_position().row;
        prev = sib.prev_sibling();
    }

    lines.reverse();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{CExtractor, CppExtractor};
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, RawAnchorOwner, SymbolKind};

    #[test]
    fn extracts_c_functions_structs_includes_and_getenv() {
        let src = r#"
#include <stdlib.h>
#include "config.h"

/* Holds runtime config. */
struct Config {
    int port;
};

typedef unsigned long size_t;

// Loads environment variables.
int load_config(void) {
    // int fake_in_comment(void) {}
    const char *host = getenv("APP_HOST");
    return host != NULL ? 0 : 1;
}
"#;
        let out = CExtractor
            .extract("src/config.c", src.as_bytes())
            .expect("c extract");

        assert_eq!(out.imports, vec!["stdlib.h", "config.h"]);
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Config" && s.kind == SymbolKind::Struct)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "size_t" && s.kind == SymbolKind::TypeAlias)
        );
        let load_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "load_config")
            .expect("load_config");
        assert_eq!(out.symbols[load_idx].kind, SymbolKind::Function);
        assert_eq!(
            out.symbols[load_idx].docstring,
            "Loads environment variables."
        );
        assert!(out.anchors.iter().any(|a| {
            a.scope == AnchorScope::ConfigEnv
                && a.text == "APP_HOST"
                && a.owner == RawAnchorOwner::SymbolIndex(load_idx)
        }));
        assert!(!out.symbols.iter().any(|s| s.name == "fake_in_comment"));
    }

    #[test]
    fn extracts_cpp_classes_methods_namespaces_and_comments_ignored() {
        let src = r#"
#include <cstdlib>

namespace net {

/* class Ghost {}; */
class Server {
public:
    void start() {}
};

void Server::stop() {
    const char *p = std::getenv("PORT");
    (void)p;
}

using Port = int;
enum Status { Ok, Err };

}
"#;
        let out = CppExtractor
            .extract("src/server.cpp", src.as_bytes())
            .expect("cpp extract");

        assert_eq!(out.imports, vec!["cstdlib"]);
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "net" && s.kind == SymbolKind::Module)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Server" && s.kind == SymbolKind::Class)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "start" && s.kind == SymbolKind::Method)
        );
        assert!(out.symbols.iter().any(|s| {
            s.name == "stop" && s.kind == SymbolKind::Method && s.qualified_name == "Server::stop"
        }));
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Port" && s.kind == SymbolKind::TypeAlias)
        );
        assert!(
            out.symbols
                .iter()
                .any(|s| s.name == "Status" && s.kind == SymbolKind::Enum)
        );
        assert!(
            out.anchors
                .iter()
                .any(|a| a.scope == AnchorScope::ConfigEnv && a.text == "PORT")
        );
        assert!(!out.symbols.iter().any(|s| s.name == "Ghost"));
    }

    #[test]
    fn recovers_functions_after_ifdef_brace_mismatch_and_extracts_error_anchors() {
        let src = r#"
static void tricky(int flag) {
  if (flag) {
#ifdef USE_ALT
    if (flag > 1) {
      return;
    } else {
#endif
      return;
    }
#ifdef USE_ALT
  }
#endif
}

jv jv_dump_string(jv x, int flags) {
  return jv_invalid_with_msg(jv_string("Equality check too deep"));
}
"#;
        let out = CExtractor
            .extract("src/jv_print.c", src.as_bytes())
            .expect("c extract recovery");
        let dump_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "jv_dump_string")
            .expect("jv_dump_string recovered");
        assert!(out.anchors.iter().any(|a| {
            a.scope == AnchorScope::ErrorMsg
                && a.text == "Equality check too deep"
                && a.owner == RawAnchorOwner::SymbolIndex(dump_idx)
        }));
    }

    #[test]
    fn extracts_c_header_function_declarations_only_in_headers() {
        let hdr = r#"
jv jv_invalid(void);
jv jv_invalid_with_msg(jv);
"#;
        let out_h = CExtractor
            .extract("src/jv.h", hdr.as_bytes())
            .expect("header extract");
        assert!(out_h.symbols.iter().any(|s| {
            s.name == "jv_invalid_with_msg" && s.kind == SymbolKind::Function && s.start_line == 2
        }));

        let out_c = CExtractor
            .extract("src/jv.c", hdr.as_bytes())
            .expect("c extract");
        assert!(out_c.symbols.is_empty());

        let guarded = r#"
#ifndef LOCFILE_H
#define LOCFILE_H
#include "jq.h"
struct locfile {
  int length;
};
struct locfile* locfile_init(jq_state *, const char *, const char *, int);
#endif
"#;
        let out_g = CExtractor
            .extract("src/locfile.h", guarded.as_bytes())
            .expect("guarded header extract");
        assert!(out_g.symbols.iter().any(|s| {
            s.name == "locfile_init" && s.kind == SymbolKind::Function && s.start_line == 7
        }));
    }
}
