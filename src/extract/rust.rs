//! Rust symbol and import extractor using `tree-sitter-rust`.
//!
//! Qualifies `impl` and `trait` methods as `Container::method`, captures leading `///` doc
//! comments across intervening attributes, and flags `#[test]` items and everything inside
//! `#[cfg(test)]` modules with `is_test = true`.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::{
    extract_signature, node_text, path_is_test, push_anchor, strip_quotes,
};
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawSymbol, SymbolKind};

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
    container: Option<&str>,
    owner_sym: Option<usize>,
    in_test_mod: bool,
    symbols: &mut Vec<RawSymbol>,
    anchors: &mut Vec<RawAnchor>,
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
            .map(|n| strip_generics(node_text(n, source)).to_string())
            .filter(|s| !s.is_empty());
        let next_container = type_name.as_deref().or(container);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_node(
                child,
                source,
                next_container,
                owner_sym,
                in_test_mod,
                symbols,
                anchors,
                imports,
            );
        }
        return;
    }

    if kind == "trait_item" {
        let name = node
            .child_by_field_name("name")
            .map(|n| node_text(n, source))
            .unwrap_or("");
        let next_sym = if !name.is_empty() {
            let idx = symbols.len();
            symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                SymbolKind::Trait,
                in_test_mod || has_test_attr(node, source),
            ));
            Some(idx)
        } else {
            owner_sym
        };
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "declaration_list" {
                let mut inner_cursor = child.walk();
                for item in child.children(&mut inner_cursor) {
                    walk_node(
                        item,
                        source,
                        Some(name),
                        next_sym,
                        in_test_mod,
                        symbols,
                        anchors,
                        imports,
                    );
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
        let next_sym = if !name.is_empty() {
            let idx = symbols.len();
            symbols.push(build_symbol(
                node,
                source,
                name,
                name.to_string(),
                SymbolKind::Module,
                is_test,
            ));
            Some(idx)
        } else {
            owner_sym
        };
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "declaration_list" {
                walk_node(
                    child, source, None, next_sym, is_test, symbols, anchors, imports,
                );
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
        let next_sym = if !name.is_empty() {
            let qualified = match (sym_kind, container) {
                (SymbolKind::Method, Some(owner)) => format!("{owner}::{name}"),
                _ => name.to_string(),
            };
            let idx = symbols.len();
            symbols.push(build_symbol(
                node,
                source,
                name,
                qualified,
                sym_kind,
                in_test_mod || has_test_attr(node, source),
            ));
            Some(idx)
        } else {
            owner_sym
        };
        extract_preceding_attr_anchors(node, source, next_sym, anchors);
        if matches!(
            sym_kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Enum | SymbolKind::Struct
        ) && let Some(body) = node.child_by_field_name("body")
        {
            walk_anchors(body, source, next_sym, anchors);
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(
            child,
            source,
            container,
            owner_sym,
            in_test_mod,
            symbols,
            anchors,
            imports,
        );
    }
}

const RUST_ROUTE_ATTRS: &[&str] = &["get", "post", "put", "delete", "patch", "route"];

fn extract_preceding_attr_anchors(
    node: Node<'_>,
    source: &[u8],
    owner_sym: Option<usize>,
    anchors: &mut Vec<RawAnchor>,
) {
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "attribute_item" {
            extract_attr_anchor(sib, source, owner_sym, anchors);
            prev = sib.prev_named_sibling();
        } else if sib.kind() == "line_comment" || sib.kind() == "block_comment" {
            prev = sib.prev_named_sibling();
        } else {
            break;
        }
    }
}

fn extract_attr_anchor(
    attr_node: Node<'_>,
    source: &[u8],
    owner_sym: Option<usize>,
    anchors: &mut Vec<RawAnchor>,
) {
    let Some(inner) = attr_inner(node_text(attr_node, source)) else {
        return;
    };
    let line = attr_node.start_position().row as u32;
    let Some((attr_name, args)) = inner.split_once('(') else {
        return;
    };
    let attr_name = attr_name.trim();
    let short_name = attr_name.rsplit("::").next().unwrap_or(attr_name);
    let Some(args) = args.strip_suffix(')') else {
        return;
    };

    if RUST_ROUTE_ATTRS.contains(&short_name) {
        if let Some(lit) = first_string_literal(args)
            && lit.starts_with('/')
        {
            push_anchor(anchors, owner_sym, AnchorScope::Route, lit, line);
        }
    } else if short_name == "error"
        && let Some(lit) = first_string_literal(args)
    {
        push_anchor(anchors, owner_sym, AnchorScope::ErrorMsg, lit, line);
    }
}

fn first_string_literal(input: &str) -> Option<&str> {
    let start = input.find('"')?;
    let rest = &input[start + 1..];
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return Some(&rest[..i]);
        }
        i += 1;
    }
    None
}

fn walk_anchors(
    node: Node<'_>,
    source: &[u8],
    owner_sym: Option<usize>,
    anchors: &mut Vec<RawAnchor>,
) {
    let kind = node.kind();

    match kind {
        "attribute_item" => {
            extract_attr_anchor(node, source, owner_sym, anchors);
            return;
        }
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(args) = node.child_by_field_name("arguments")
            {
                let func_text = node_text(func, source);
                if let Some(first) = args.named_child(0)
                    && first.kind() == "string_literal"
                {
                    let lit = strip_quotes(node_text(first, source));
                    let line = first.start_position().row as u32;
                    if func.kind() == "field_expression"
                        && let Some(field) = func.child_by_field_name("field")
                        && node_text(field, source) == "route"
                        && lit.starts_with('/')
                    {
                        push_anchor(anchors, owner_sym, AnchorScope::Route, lit, line);
                    } else if matches!(
                        func_text,
                        "env::var" | "std::env::var" | "env::var_os" | "std::env::var_os"
                    ) {
                        push_anchor(anchors, owner_sym, AnchorScope::ConfigEnv, lit, line);
                    }
                }
                if is_error_constructor_path(func_text)
                    && let Some((lit, line)) = first_error_arg_literal(args, source)
                    && !lit.is_empty()
                {
                    push_anchor(anchors, owner_sym, AnchorScope::ErrorMsg, lit, line);
                }
            }
        }
        "macro_invocation" => {
            if let Some(mac) = node.child_by_field_name("macro") {
                let mac_name = node_text(mac, source);
                let short = mac_name.rsplit("::").next().unwrap_or(mac_name);
                if let Some(tok_tree) = node.named_child(1)
                    && let Some(lit) = first_string_literal(node_text(tok_tree, source))
                {
                    let line = tok_tree.start_position().row as u32;
                    if matches!(short, "env" | "option_env") {
                        push_anchor(anchors, owner_sym, AnchorScope::ConfigEnv, lit, line);
                    } else if matches!(short, "bail" | "anyhow" | "panic" | "eprintln") {
                        push_anchor(anchors, owner_sym, AnchorScope::ErrorMsg, lit, line);
                    }
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_anchors(child, source, owner_sym, anchors);
    }
}

fn is_error_constructor_path(func_text: &str) -> bool {
    let trimmed = func_text.trim();
    if trimmed == "Err" || trimmed.ends_with("::Err") {
        return true;
    }
    let mut segs = trimmed.rsplit("::");
    let Some(last) = segs.next() else {
        return false;
    };
    if last.ends_with("Error") {
        return true;
    }
    segs.next().is_some_and(|prev| prev.ends_with("Error"))
}

fn first_error_arg_literal<'a>(args: Node<'_>, source: &'a [u8]) -> Option<(&'a str, u32)> {
    let mut cursor = args.walk();
    for arg in args.named_children(&mut cursor) {
        if arg.kind() == "string_literal" {
            let lit = strip_quotes(node_text(arg, source));
            if !lit.is_empty() {
                return Some((lit, arg.start_position().row as u32));
            }
        } else if arg.kind() == "macro_invocation"
            && let Some(mac) = arg.child_by_field_name("macro")
        {
            let mac_name = node_text(mac, source);
            let short = mac_name.rsplit("::").next().unwrap_or(mac_name);
            if short == "format"
                && let Some(tok_tree) = arg.named_child(1)
                && let Some(lit) = first_string_literal(node_text(tok_tree, source))
                && !lit.is_empty()
            {
                return Some((lit, tok_tree.start_position().row as u32));
            }
        }
    }
    None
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

fn strip_generics(ty: &str) -> &str {
    ty.split('<').next().unwrap_or(ty).trim()
}

fn attr_inner(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("#[")
        .and_then(|s| s.strip_suffix(']'))
        .map(str::trim)
}

fn is_test_attr(raw: &str) -> bool {
    let Some(inner) = attr_inner(raw) else {
        return false;
    };
    let path = inner.split('(').next().unwrap_or(inner).trim();
    path == "test" || path.ends_with("::test")
}

fn is_cfg_test_attr(raw: &str) -> bool {
    let Some(inner) = attr_inner(raw) else {
        return false;
    };
    let Some(rest) = inner.strip_prefix("cfg") else {
        return false;
    };
    let rest = rest.trim_start();
    let Some(args) = rest.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    contains_standalone_token_outside_strings(args, "test")
}

fn contains_standalone_token_outside_strings(input: &str, token: &str) -> bool {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            i += 1;
            continue;
        }
        if b.is_ascii_alphanumeric() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            if &input[start..i] == token {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

fn has_test_attr(node: Node<'_>, source: &[u8]) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(sib) = prev {
        if sib.kind() == "attribute_item" {
            if is_test_attr(node_text(sib, source)) {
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
            if is_cfg_test_attr(node_text(sib, source)) {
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
    use crate::types::{AnchorScope, RawAnchorOwner, SymbolKind};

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
            .extract(
                "broken.rs",
                b"pub fn oops( { let x = ; }\npub fn valid_sibling() {}\n",
            )
            .expect("broken must not error");
        assert!(broken.symbols.iter().any(|s| s.name == "valid_sibling"));
    }

    #[test]
    fn handles_generic_impls_trait_defaults_and_test_attr_negatives() {
        let src = r#"
#[cfg(feature = "testing")]
pub fn feature_gated() {}

#[allow(dead_code)] // test
pub fn commented_fn() {}

#[tokio::test]
async fn async_unit() {}

pub struct Store<'a, T> {
    data: &'a T,
}

impl<'a, T> Store<'a, T> {
    pub fn get(&self) -> &'a T {
        self.data
    }
}

pub trait MyTrait {
    fn default_fn(&self) {}
}
"#;
        let extracted = RustExtractor
            .extract("src/store.rs", src.as_bytes())
            .expect("rust extract");

        let feature_gated = extracted
            .symbols
            .iter()
            .find(|s| s.name == "feature_gated")
            .expect("feature_gated");
        assert!(!feature_gated.is_test);

        let commented_fn = extracted
            .symbols
            .iter()
            .find(|s| s.name == "commented_fn")
            .expect("commented_fn");
        assert!(!commented_fn.is_test);

        let async_unit = extracted
            .symbols
            .iter()
            .find(|s| s.name == "async_unit")
            .expect("async_unit");
        assert!(async_unit.is_test);

        let get = extracted
            .symbols
            .iter()
            .find(|s| s.name == "get")
            .expect("get");
        assert_eq!(get.qualified_name, "Store::get");

        let default_fn = extracted
            .symbols
            .iter()
            .find(|s| s.name == "default_fn")
            .expect("default_fn");
        assert_eq!(default_fn.qualified_name, "MyTrait::default_fn");
    }

    #[test]
    fn extracts_high_signal_rust_anchors_and_rejects_ordinary_strings() {
        let src = r#"
#[derive(Debug)]
pub enum AppError {
    #[error("database unreachable")]
    DbDown,
}

#[get("/api/v1/users")]
pub fn list_users() {
    let note = "ordinary local string";
    let sql = "SELECT * FROM users";
    let _url = std::env::var("DATABASE_URL");
    let _key = option_env!("API_KEY");
    let _ = note;
    let _ = sql;
    bail!("user quota exceeded");
}

pub fn mount_routes(router: Router) {
    router.route("/health", get_health);
}
"#;
        let extracted = RustExtractor
            .extract("src/routes.rs", src.as_bytes())
            .expect("rust anchor extract");

        let err_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "AppError")
            .expect("AppError");
        let list_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "list_users")
            .expect("list_users");
        let mount_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "mount_routes")
            .expect("mount_routes");

        let has = |scope: AnchorScope, text: &str, owner: RawAnchorOwner| {
            extracted
                .anchors
                .iter()
                .any(|a| a.scope == scope && a.text == text && a.owner == owner)
        };

        assert!(has(
            AnchorScope::ErrorMsg,
            "database unreachable",
            RawAnchorOwner::SymbolIndex(err_idx)
        ));
        assert!(has(
            AnchorScope::Route,
            "/api/v1/users",
            RawAnchorOwner::SymbolIndex(list_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "DATABASE_URL",
            RawAnchorOwner::SymbolIndex(list_idx)
        ));
        assert!(has(
            AnchorScope::ConfigEnv,
            "API_KEY",
            RawAnchorOwner::SymbolIndex(list_idx)
        ));
        assert!(has(
            AnchorScope::ErrorMsg,
            "user quota exceeded",
            RawAnchorOwner::SymbolIndex(list_idx)
        ));
        assert!(has(
            AnchorScope::Route,
            "/health",
            RawAnchorOwner::SymbolIndex(mount_idx)
        ));

        assert!(
            !extracted
                .anchors
                .iter()
                .any(|a| a.text.contains("ordinary local string"))
        );
        assert!(
            !extracted
                .anchors
                .iter()
                .any(|a| a.text.contains("SELECT * FROM users"))
        );
    }

    #[test]
    fn extracts_idiomatic_rust_error_paths_and_excludes_plain_prints() {
        let src = r#"
pub fn fail_paths(x: u32) -> Result<(), SetuError> {
    let msg = "hello";
    println!("normal stdout: {msg}");
    let _formatted = format!("not an error: {x}");
    eprintln!("stderr diagnostic failed");
    if x == 0 {
        return Err("invalid token");
    }
    if x == 1 {
        return Err(format!("failed code: {x}"));
    }
    if x == 2 {
        return Err(SetuError::Storage("corrupt index file"));
    }
    if x == 3 {
        return Err(SetuError::InvalidInput(format!("bad input: {x}")));
    }
    let _io = std::io::Error::new(std::io::ErrorKind::Other, "socket closed");
    Ok(())
}
"#;
        let extracted = RustExtractor
            .extract("src/errors.rs", src.as_bytes())
            .expect("rust error extract");

        let fn_idx = extracted
            .symbols
            .iter()
            .position(|s| s.name == "fail_paths")
            .expect("fail_paths");

        let err_texts: Vec<&str> = extracted
            .anchors
            .iter()
            .filter(|a| {
                a.scope == AnchorScope::ErrorMsg && a.owner == RawAnchorOwner::SymbolIndex(fn_idx)
            })
            .map(|a| a.text.as_str())
            .collect();

        assert!(err_texts.contains(&"stderr diagnostic failed"));
        assert!(err_texts.contains(&"invalid token"));
        assert!(err_texts.contains(&"failed code: {x}"));
        assert!(err_texts.contains(&"corrupt index file"));
        assert!(err_texts.contains(&"bad input: {x}"));
        assert!(err_texts.contains(&"socket closed"));
        assert_eq!(
            err_texts
                .iter()
                .filter(|&&t| t == "corrupt index file")
                .count(),
            1
        );

        assert!(!err_texts.iter().any(|t| t.contains("hello")));
        assert!(!err_texts.iter().any(|t| t.contains("normal stdout")));
        assert!(!err_texts.iter().any(|t| t.contains("not an error")));
    }
}
