//! JavaScript, JSX, TypeScript, and TSX symbol/import extractor.
//!
//! Selects the TSX grammar for `.tsx` paths and promotes uppercase arrow/function expressions
//! in `.jsx`/`.tsx` files to `SymbolKind::Component`. Only leading `/** ... */` JSDoc comments
//! are attached as docstrings.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{
    extract_signature, node_text, path_is_test, push_anchor, strip_quotes,
};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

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
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str());
        let lang = if ext.is_some_and(|s| s.eq_ignore_ascii_case("tsx")) {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        };
        extract_with_language(path, source, lang)
    }
}

struct WalkCtx<'a> {
    source: &'a [u8],
    file_is_test: bool,
    is_jsx_like: bool,
    symbols: &'a mut Vec<RawSymbol>,
    anchors: &'a mut Vec<RawAnchor>,
    imports: &'a mut Vec<String>,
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
    let mut anchors = Vec::new();
    let mut imports = Vec::new();
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str());
    let mut ctx = WalkCtx {
        source,
        file_is_test: path_is_test(path),
        is_jsx_like: ext
            .is_some_and(|s| s.eq_ignore_ascii_case("jsx") || s.eq_ignore_ascii_case("tsx")),
        symbols: &mut symbols,
        anchors: &mut anchors,
        imports: &mut imports,
    };

    walk_node(tree.root_node(), None, None, false, &mut ctx);

    Ok(ExtractedFile {
        symbols,
        anchors,
        imports,
    })
}

fn walk_node(
    node: Node<'_>,
    class_name: Option<&str>,
    owner_sym: Option<usize>,
    is_exported: bool,
    ctx: &mut WalkCtx<'_>,
) {
    let source = ctx.source;
    let kind = node.kind();

    if kind == "import_statement" {
        if let Some(src_node) = node.child_by_field_name("source") {
            let text = node_text(src_node, source)
                .trim()
                .trim_matches(|c| c == '"' || c == '\'');
            if !text.is_empty() {
                ctx.imports.push(text.to_string());
            }
        }
        return;
    }

    if kind == "export_statement" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_node(child, class_name, owner_sym, true, ctx);
        }
        return;
    }

    if kind == "class_declaration" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let qualified = match class_name {
            Some(parent) if !parent.is_empty() && !name.is_empty() => format!("{parent}.{name}"),
            _ => name.to_string(),
        };
        let next_sym = if !name.is_empty() {
            let idx = ctx.symbols.len();
            ctx.symbols.push(build_symbol(
                node,
                source,
                name,
                qualified.clone(),
                SymbolKind::Class,
                is_exported,
                ctx.file_is_test,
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
                walk_node(child, next_owner, next_sym, false, ctx);
            }
        }
        return;
    }

    if kind == "method_definition" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let next_sym = if !name.is_empty() {
            let qualified = match class_name {
                Some(owner) if !owner.is_empty() => format!("{owner}.{name}"),
                _ => name.to_string(),
            };
            let idx = ctx.symbols.len();
            ctx.symbols.push(build_symbol(
                node,
                source,
                name,
                qualified,
                SymbolKind::Method,
                false,
                ctx.file_is_test,
            ));
            Some(idx)
        } else {
            owner_sym
        };
        if let Some(body) = node.child_by_field_name("body") {
            walk_anchors(body, next_sym, ctx);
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
                walk_anchors(val, owner_sym, ctx);
                continue;
            }
            let name = child
                .child_by_field_name("name")
                .map(|n| node_text(n, source))
                .unwrap_or("");
            let next_sym = if !name.is_empty() {
                let starts_upper = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
                let sym_kind = if ctx.is_jsx_like && starts_upper {
                    SymbolKind::Component
                } else {
                    SymbolKind::Function
                };
                let idx = ctx.symbols.len();
                ctx.symbols.push(build_symbol(
                    node,
                    source,
                    name,
                    name.to_string(),
                    sym_kind,
                    is_exported,
                    ctx.file_is_test,
                ));
                Some(idx)
            } else {
                owner_sym
            };
            walk_anchors(val, next_sym, ctx);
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
        let next_sym = if !name.is_empty() {
            let idx = ctx.symbols.len();
            ctx.symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                sym_kind,
                is_exported,
                ctx.file_is_test,
            ));
            Some(idx)
        } else {
            owner_sym
        };
        if sym_kind == SymbolKind::Function
            && let Some(body) = node.child_by_field_name("body")
        {
            walk_anchors(body, next_sym, ctx);
        }
        return;
    }

    if matches!(
        kind,
        "expression_statement" | "return_statement" | "throw_statement" | "jsx_element"
    ) {
        walk_anchors(node, owner_sym, ctx);
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(child, class_name, owner_sym, false, ctx);
    }
}

const UI_ATTRS: &[&str] = &[
    "label",
    "placeholder",
    "title",
    "alt",
    "aria-label",
    "helperText",
    "emptyText",
];

const ROUTE_METHODS: &[&str] = &["get", "post", "put", "patch", "delete", "route", "use"];

fn walk_anchors(node: Node<'_>, owner_sym: Option<usize>, ctx: &mut WalkCtx<'_>) {
    let source = ctx.source;
    let kind = node.kind();

    match kind {
        "jsx_text" => {
            let text = node_text(node, source);
            push_anchor(
                ctx.anchors,
                owner_sym,
                AnchorScope::UiText,
                text,
                node.start_position().row as u32,
            );
            return;
        }
        "jsx_attribute" => {
            let attr_name = node
                .named_child(0)
                .map(|n| node_text(n, source))
                .unwrap_or("");
            if UI_ATTRS.contains(&attr_name)
                && let Some(val) = node.named_child(1)
            {
                if let Some(lit) = extract_jsx_attr_string(val, source) {
                    push_anchor(
                        ctx.anchors,
                        owner_sym,
                        AnchorScope::UiText,
                        lit,
                        val.start_position().row as u32,
                    );
                } else if val.kind() == "jsx_expression" {
                    walk_anchors(val, owner_sym, ctx);
                }
            }
            return;
        }
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(args) = node.child_by_field_name("arguments")
                && let Some(first) = args.named_child(0)
                && first.kind() == "string"
            {
                let func_text = node_text(func, source);
                let lit = strip_quotes(node_text(first, source));
                if is_i18n_call(func_text) {
                    push_anchor(
                        ctx.anchors,
                        owner_sym,
                        AnchorScope::I18n,
                        lit,
                        first.start_position().row as u32,
                    );
                } else if func.kind() == "member_expression"
                    && let Some(prop) = func.child_by_field_name("property")
                    && ROUTE_METHODS.contains(&node_text(prop, source))
                    && lit.starts_with('/')
                {
                    push_anchor(
                        ctx.anchors,
                        owner_sym,
                        AnchorScope::Route,
                        lit,
                        first.start_position().row as u32,
                    );
                }
            }
        }
        "pair" => {
            if let Some(key) = node.child_by_field_name("key")
                && strip_quotes(node_text(key, source)) == "path"
                && let Some(val) = node.child_by_field_name("value")
                && val.kind() == "string"
            {
                let lit = strip_quotes(node_text(val, source));
                if lit.starts_with('/') {
                    push_anchor(
                        ctx.anchors,
                        owner_sym,
                        AnchorScope::Route,
                        lit,
                        val.start_position().row as u32,
                    );
                }
            }
        }
        "member_expression" => {
            if let Some(obj) = node.child_by_field_name("object")
                && is_env_object(obj, source)
                && let Some(prop) = node.child_by_field_name("property")
            {
                let key = node_text(prop, source);
                push_anchor(
                    ctx.anchors,
                    owner_sym,
                    AnchorScope::ConfigEnv,
                    key,
                    prop.start_position().row as u32,
                );
                return;
            }
        }
        "subscript_expression" => {
            if let Some(obj) = node.child_by_field_name("object")
                && is_env_object(obj, source)
                && let Some(idx) = node.child_by_field_name("index")
                && idx.kind() == "string"
            {
                let key = strip_quotes(node_text(idx, source));
                push_anchor(
                    ctx.anchors,
                    owner_sym,
                    AnchorScope::ConfigEnv,
                    key,
                    idx.start_position().row as u32,
                );
                return;
            }
        }
        "new_expression" => {
            if let Some(ctor) = node.child_by_field_name("constructor")
                && node_text(ctor, source).ends_with("Error")
                && let Some(args) = node.child_by_field_name("arguments")
                && let Some(first) = args.named_child(0)
                && first.kind() == "string"
            {
                let msg = strip_quotes(node_text(first, source));
                push_anchor(
                    ctx.anchors,
                    owner_sym,
                    AnchorScope::ErrorMsg,
                    msg,
                    first.start_position().row as u32,
                );
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_anchors(child, owner_sym, ctx);
    }
}

fn extract_jsx_attr_string<'a>(val: Node<'_>, source: &'a [u8]) -> Option<&'a str> {
    if val.kind() == "string" {
        return Some(strip_quotes(node_text(val, source)));
    }
    if val.kind() == "jsx_expression"
        && let Some(inner) = val.named_child(0)
        && inner.kind() == "string"
    {
        return Some(strip_quotes(node_text(inner, source)));
    }
    None
}

fn is_i18n_call(func_text: &str) -> bool {
    matches!(func_text, "t" | "i18n.t" | "i18next.t" | "translate")
}

fn is_env_object(node: Node<'_>, source: &[u8]) -> bool {
    let text = node_text(node, source);
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    compact == "process.env" || compact == "import.meta.env"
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
    use crate::types::{AnchorScope, RawAnchorOwner, SymbolKind};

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
            .extract(
                "broken.js",
                b"export function validSibling() {}\nexport function oops( {\n",
            )
            .expect("broken must not error");
        assert!(broken.symbols.iter().any(|s| s.name == "validSibling"));
    }

    #[test]
    fn handles_utf8_tsx_path_export_default_js_fn_and_nested_class() {
        let tsx_src = b"export const Widget = () => <div />;\n";
        let tsx = TsExtractor
            .extract("src/コンポーネント.tsx", tsx_src)
            .expect("utf8 tsx");
        assert_eq!(tsx.symbols[0].kind, SymbolKind::Component);
        assert!(tsx.symbols[0].is_public);

        let js_src = r#"
export default function main() {}
function helper() {}
class Outer {
    static Inner = class Inner {
        run() {}
    };
}
"#;
        let js = JsExtractor
            .extract("src/app.js", js_src.as_bytes())
            .expect("js extract");
        let main_fn = js.symbols.iter().find(|s| s.name == "main").expect("main");
        assert!(main_fn.is_public);

        let helper = js
            .symbols
            .iter()
            .find(|s| s.name == "helper")
            .expect("helper");
        assert!(!helper.is_public);
        assert_eq!(helper.kind, SymbolKind::Function);
    }

    #[test]
    fn extracts_high_signal_anchors_and_rejects_ordinary_strings() {
        let src = r#"
const plain = "hello world";
console.log("debug log");
export const BillingCard = () => {
  const apiUrl = process.env.API_URL;
  const token = process.env["AUTH_TOKEN"];
  const mode = import.meta.env.VITE_MODE;
  if (!token) {
    throw new AuthError("missing session token");
  }
  return (
    <div className="card-root" aria-label="Billing summary">
      <h2>Total Revenue</h2>
      <input placeholder="Search invoices" label={"Filter"} />
    </div>
  );
};
export function registerRoutes(app) {
  app.get("/api/billing", () => {});
  return { path: "/healthz" };
}
"#;
        let extracted = TsExtractor
            .extract("src/BillingCard.tsx", src.as_bytes())
            .expect("tsx anchor extract");

        let card_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "BillingCard")
            .expect("BillingCard");
        let routes_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "registerRoutes")
            .expect("registerRoutes");

        let has = |scope: AnchorScope, text: &str, owner: RawAnchorOwner| {
            extracted
                .anchors
                .iter()
                .any(|a| a.scope == scope && a.text == text && a.owner == owner)
        };

        assert!(has(
            AnchorScope::UiText,
            "Total Revenue",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::UiText,
            "Billing summary",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::UiText,
            "Search invoices",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::UiText,
            "Filter",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "API_URL",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "AUTH_TOKEN",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "VITE_MODE",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::ErrorMsg,
            "missing session token",
            RawAnchorOwner::SymbolIndex(card_idx)
        ));
        assert!(has(
            AnchorScope::Route,
            "/api/billing",
            RawAnchorOwner::SymbolIndex(routes_idx)
        ));
        assert!(has(
            AnchorScope::Route,
            "/healthz",
            RawAnchorOwner::SymbolIndex(routes_idx)
        ));

        // Negative checks: plain strings, logs, and className must not be indexed.
        assert!(!extracted.anchors.iter().any(|a| a.text == "hello world"));
        assert!(!extracted.anchors.iter().any(|a| a.text == "debug log"));
        assert!(!extracted.anchors.iter().any(|a| a.text == "card-root"));
    }

    #[test]
    fn extracts_i18n_calls_in_jsx_attrs_and_expressions() {
        let src = r#"
export const Picker = () => {
  const hint = i18n.t("labels.hint");
  return <div aria-label={t("labels.colorPicker")}>{hint}</div>;
};
"#;
        let extracted = TsExtractor
            .extract("src/Picker.tsx", src.as_bytes())
            .expect("tsx i18n extract");
        let picker_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "Picker")
            .expect("Picker");
        assert!(extracted.anchors.iter().any(|a| {
            a.scope == AnchorScope::I18n
                && a.text == "labels.colorPicker"
                && a.owner == RawAnchorOwner::SymbolIndex(picker_idx)
        }));
        assert!(extracted.anchors.iter().any(|a| {
            a.scope == AnchorScope::I18n
                && a.text == "labels.hint"
                && a.owner == RawAnchorOwner::SymbolIndex(picker_idx)
        }));
    }
}
