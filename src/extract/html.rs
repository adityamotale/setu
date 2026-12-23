//! HTML visible-text anchor extractor using `tree-sitter-html`.
//!
//! Emits `AnchorScope::UiText` anchors with structural tag descriptors (`<tag id="...">` /
//! `<tag class="...">` / `<tag>`). Skips `script`, `style`, `noscript`, `template`, and
//! punctuation-only text nodes.

use tree_sitter::{Node, Parser};

use crate::error::{Result, SetuError};
use crate::extract::common::node_text;
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawAnchorOwner};

pub(crate) struct HtmlExtractor;

impl LanguageExtractor for HtmlExtractor {
    fn language(&self) -> Language {
        Language::Html
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["html", "htm"]
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_html::LANGUAGE.into())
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

        let mut anchors = Vec::new();
        walk_node(tree.root_node(), source, "document", false, &mut anchors);

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

fn walk_node(node: Node<'_>, source: &[u8], owner: &str, skip: bool, anchors: &mut Vec<RawAnchor>) {
    let kind = node.kind();

    if kind == "script_element" || kind == "style_element" {
        return;
    }

    if kind == "element" {
        let (tag_name, next_owner) = element_descriptor(node, source);
        let next_skip = skip
            || tag_name.eq_ignore_ascii_case("script")
            || tag_name.eq_ignore_ascii_case("style")
            || tag_name.eq_ignore_ascii_case("noscript")
            || tag_name.eq_ignore_ascii_case("template");

        if next_skip {
            return;
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            walk_node(child, source, &next_owner, false, anchors);
        }
        return;
    }

    if !skip && kind == "text" {
        let raw = node_text(node, source);
        let normalized = normalize_text(raw);
        if has_visible_content(&normalized) {
            anchors.push(RawAnchor {
                owner: RawAnchorOwner::Structural(owner.to_string()),
                scope: AnchorScope::UiText,
                text: normalized,
                line: node.start_position().row as u32,
            });
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_node(child, source, owner, skip, anchors);
    }
}

fn element_descriptor(node: Node<'_>, source: &[u8]) -> (String, String) {
    let mut tag = String::new();
    let mut id_val = None;
    let mut test_id_val = None;
    let mut aria_label_val = None;
    let mut class_val = None;

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() != "start_tag" && child.kind() != "self_closing_tag" {
            continue;
        }
        let mut tag_cursor = child.walk();
        for part in child.children(&mut tag_cursor) {
            if part.kind() == "tag_name" {
                tag = node_text(part, source).to_string();
            } else if part.kind() == "attribute" {
                let name = part
                    .named_child(0)
                    .map(|n| node_text(n, source))
                    .unwrap_or("");
                let value = part.named_child(1).map(|n| {
                    node_text(n, source)
                        .trim()
                        .trim_matches(|c| c == '"' || c == '\'')
                        .to_string()
                });
                if name.eq_ignore_ascii_case("id") {
                    id_val = value;
                } else if name.eq_ignore_ascii_case("data-testid") {
                    test_id_val = value;
                } else if name.eq_ignore_ascii_case("aria-label") {
                    aria_label_val = value;
                } else if name.eq_ignore_ascii_case("class") {
                    class_val = value;
                }
            }
        }
        break;
    }

    let owner = if let Some(id) = id_val.filter(|s| !s.is_empty()) {
        format!("<{tag} id=\"{id}\">")
    } else if let Some(test_id) = test_id_val.filter(|s| !s.is_empty()) {
        format!("<{tag} data-testid=\"{test_id}\">")
    } else if let Some(aria) = aria_label_val.filter(|s| !s.is_empty()) {
        format!("<{tag} aria-label=\"{aria}\">")
    } else if let Some(class) = class_val.filter(|s| !s.is_empty()) {
        format!("<{tag} class=\"{class}\">")
    } else if !tag.is_empty() {
        format!("<{tag}>")
    } else {
        "document".to_string()
    };

    (tag, owner)
}

fn normalize_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim_end().to_string()
}

fn has_visible_content(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::HtmlExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, RawAnchorOwner};

    #[test]
    fn extracts_visible_html_text_and_skips_scripts_styles() {
        let src = r#"
<div id="billing-card">
  <h1>Billing</h1>
  <button class="cta">Upgrade Now</button>
  <script>console.log("hidden")</script>
  <style>.cta { color: red; }</style>
  <noscript>No JS</noscript>
  <p>   ...   </p>
</div>
"#;
        let extracted = HtmlExtractor
            .extract("index.html", src.as_bytes())
            .expect("html extract");

        assert!(extracted.symbols.is_empty());
        assert_eq!(extracted.anchors.len(), 2);

        assert_eq!(extracted.anchors[0].text, "Billing");
        assert_eq!(
            extracted.anchors[0].owner,
            RawAnchorOwner::Structural("<h1>".to_string())
        );
        assert_eq!(extracted.anchors[0].scope, AnchorScope::UiText);

        assert_eq!(extracted.anchors[1].text, "Upgrade Now");
        assert_eq!(
            extracted.anchors[1].owner,
            RawAnchorOwner::Structural("<button class=\"cta\">".to_string())
        );

        assert!(!extracted.anchors.iter().any(|a| a.text.contains("hidden")));
        assert!(!extracted.anchors.iter().any(|a| a.text.contains("color")));
        assert!(!extracted.anchors.iter().any(|a| a.text.contains("No JS")));
    }

    #[test]
    fn handles_empty_and_malformed_html() {
        let empty = HtmlExtractor.extract("empty.html", b"").expect("empty");
        assert!(empty.anchors.is_empty());

        let broken = HtmlExtractor
            .extract("broken.html", b"<div id=\"x\"><p>Unclosed")
            .expect("broken must not error");
        assert_eq!(broken.anchors.len(), 1);
    }

    #[test]
    fn skips_template_and_uses_owner_attribute_priority() {
        let src = r#"
<section data-testid="hero" class="hero-cls">Hero Title</section>
<button aria-label="Close modal" class="btn">X</button>
<template><div>Hidden template text</div></template>
"#;
        let extracted = HtmlExtractor
            .extract("page.html", src.as_bytes())
            .expect("html extract");

        assert_eq!(extracted.anchors.len(), 2);
        assert_eq!(
            extracted.anchors[0].owner,
            RawAnchorOwner::Structural("<section data-testid=\"hero\">".to_string())
        );
        assert_eq!(
            extracted.anchors[1].owner,
            RawAnchorOwner::Structural("<button aria-label=\"Close modal\">".to_string())
        );
        assert!(
            !extracted
                .anchors
                .iter()
                .any(|a| a.text.contains("Hidden template"))
        );
    }
}
