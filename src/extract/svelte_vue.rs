//! Zero-crate Svelte and Vue SFC extractor delegating to `JsExtractor`/`TsExtractor` and `HtmlExtractor`.
//!
//! Splits `<script ...>...</script>` blocks and template/HTML regions while tracking exact
//! 0-based line offsets and re-indexing `RawAnchorOwner::SymbolIndex` across merged blocks.

use crate::error::Result;
use crate::extract::html::HtmlExtractor;
use crate::extract::js_ts::{JsExtractor, TsExtractor};
use crate::traits::LanguageExtractor;
use crate::types::{ExtractedFile, Language, RawAnchorOwner};

pub(crate) struct SvelteVueExtractor {
    pub(crate) lang: Language,
}

impl LanguageExtractor for SvelteVueExtractor {
    fn language(&self) -> Language {
        self.lang
    }

    fn extensions(&self) -> &'static [&'static str] {
        match self.lang {
            Language::Svelte => &["svelte"],
            Language::Vue => &["vue"],
            _ => &[],
        }
    }

    fn extract(&self, path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let text = match std::str::from_utf8(source) {
            Ok(s) => s,
            Err(_) => {
                return Ok(ExtractedFile {
                    symbols: Vec::new(),
                    anchors: Vec::new(),
                    imports: Vec::new(),
                });
            }
        };

        let mut merged = ExtractedFile {
            symbols: Vec::new(),
            anchors: Vec::new(),
            imports: Vec::new(),
        };

        let is_vue = self.lang == Language::Vue;
        let blocks = split_sfc_blocks(text, is_vue);

        for block in blocks {
            let sub = match block.kind {
                BlockKind::Script { is_ts } => {
                    if is_ts {
                        TsExtractor.extract(path, block.body.as_bytes())?
                    } else {
                        JsExtractor.extract(path, block.body.as_bytes())?
                    }
                }
                BlockKind::Markup => HtmlExtractor.extract(path, block.body.as_bytes())?,
            };

            let sym_base = merged.symbols.len();
            for mut sym in sub.symbols {
                sym.start_line = sym.start_line.saturating_add(block.start_line);
                sym.end_line = sym.end_line.saturating_add(block.start_line);
                sym.start_byte = sym.start_byte.saturating_add(block.start_byte);
                sym.end_byte = sym.end_byte.saturating_add(block.start_byte);
                merged.symbols.push(sym);
            }
            for mut anc in sub.anchors {
                anc.line = anc.line.saturating_add(block.start_line);
                if let RawAnchorOwner::SymbolIndex(idx) = anc.owner {
                    anc.owner = RawAnchorOwner::SymbolIndex(sym_base + idx);
                }
                merged.anchors.push(anc);
            }
            merged.imports.extend(sub.imports);
        }

        Ok(merged)
    }
}

enum BlockKind {
    Script { is_ts: bool },
    Markup,
}

struct SfcBlock<'a> {
    kind: BlockKind,
    start_line: u32,
    start_byte: u32,
    body: &'a str,
}

fn split_sfc_blocks<'a>(src: &'a str, is_vue: bool) -> Vec<SfcBlock<'a>> {
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    let mut line = 0u32;

    while cursor < src.len() {
        let rest = &src[cursor..];
        let Some(rel_lt) = rest.find('<') else {
            if !is_vue && !rest.trim().is_empty() {
                blocks.push(SfcBlock {
                    kind: BlockKind::Markup,
                    start_line: line,
                    start_byte: cursor as u32,
                    body: rest,
                });
            }
            break;
        };

        let tag_start = cursor + rel_lt;
        let between = &src[cursor..tag_start];
        if !is_vue && !between.trim().is_empty() {
            blocks.push(SfcBlock {
                kind: BlockKind::Markup,
                start_line: line,
                start_byte: cursor as u32,
                body: between,
            });
        }
        line += count_newlines(between);

        let tag_rest = &src[tag_start..];
        if let Some(tag_name) = match_open_tag(tag_rest) {
            let Some(gt_rel) = tag_rest.find('>') else {
                break;
            };
            let open_tag = &tag_rest[..gt_rel + 1];
            let body_start = tag_start + gt_rel + 1;
            let body_line = line + count_newlines(open_tag);

            let close_pat = format!("</{tag_name}");
            let after_open = &src[body_start..];
            let Some((body_len, close_end)) = find_close_tag(after_open, &close_pat) else {
                // Unclosed tag: emit markup safely without panicking.
                break;
            };
            let body = &after_open[..body_len];
            let full_consumed = &after_open[..close_end];

            if tag_name.eq_ignore_ascii_case("script") {
                blocks.push(SfcBlock {
                    kind: BlockKind::Script {
                        is_ts: has_ts_lang_attr(open_tag),
                    },
                    start_line: body_line,
                    start_byte: body_start as u32,
                    body,
                });
            } else if tag_name.eq_ignore_ascii_case("template") && is_vue {
                blocks.push(SfcBlock {
                    kind: BlockKind::Markup,
                    start_line: body_line,
                    start_byte: body_start as u32,
                    body,
                });
            }

            line = body_line + count_newlines(full_consumed);
            cursor = body_start + close_end;
        } else {
            // Not a top-level script/style/template open tag.
            let next_pos = match tag_rest.find('>') {
                Some(gt_rel) => tag_start + gt_rel + 1,
                None => src.len(),
            };
            let chunk = &src[tag_start..next_pos];
            if !is_vue && !chunk.trim().is_empty() {
                // Merge consecutive Svelte markup until next <script or <style.
                let end = find_next_special_tag(&src[tag_start..])
                    .map(|off| tag_start + off)
                    .unwrap_or(src.len());
                let markup = &src[tag_start..end];
                blocks.push(SfcBlock {
                    kind: BlockKind::Markup,
                    start_line: line,
                    start_byte: tag_start as u32,
                    body: markup,
                });
                line += count_newlines(markup);
                cursor = end;
            } else {
                line += count_newlines(chunk);
                cursor = next_pos;
            }
        }
    }

    blocks
}

fn match_open_tag(s: &str) -> Option<&'static str> {
    for name in ["script", "style", "template"] {
        if let Some(after) = strip_prefix_ascii_ci(s, name)
            && after
                .bytes()
                .next()
                .is_some_and(|b| matches!(b, b'>' | b' ' | b'\t' | b'\n' | b'\r'))
        {
            return Some(name);
        }
    }
    None
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let inner = s.strip_prefix('<')?;
    let prefix = inner.get(..tag.len())?;
    prefix
        .eq_ignore_ascii_case(tag)
        .then_some(&inner[tag.len()..])
}

fn find_close_tag(s: &str, close_pat: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let pat_lower = close_pat.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(rel) = lower[search..].find(&pat_lower) {
        let pos = search + rel;
        let after = pos + pat_lower.len();
        if let Some(gt_rel) = lower[after..].find('>') {
            let gap = &lower[after..after + gt_rel];
            if gap.trim().is_empty() {
                return Some((pos, after + gt_rel + 1));
            }
        }
        search = after;
    }
    None
}

fn find_next_special_tag(s: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(rel) = s[offset..].find('<') {
        let pos = offset + rel;
        if match_open_tag(&s[pos..]).is_some_and(|t| t == "script" || t == "style") {
            return Some(pos);
        }
        offset = pos + 1;
    }
    None
}

fn has_ts_lang_attr(open_tag: &str) -> bool {
    let lower = open_tag.to_ascii_lowercase();
    lower.contains("lang=\"ts\"")
        || lower.contains("lang='ts'")
        || lower.contains("lang=\"typescript\"")
        || lower.contains("lang='typescript'")
}

fn count_newlines(s: &str) -> u32 {
    s.bytes().filter(|&b| b == b'\n').count() as u32
}

#[cfg(test)]
mod tests {
    use super::SvelteVueExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, Language, RawAnchorOwner, SymbolKind};

    #[test]
    fn extracts_vue_sfc_with_ts_script_and_shifted_lines() {
        let src = r#"<template>
  <div class="card">
    <h1>Billing Overview</h1>
  </div>
</template>

<script lang="ts">
interface Item {
  id: string;
}
export function loadItems(): Item[] {
  const url = process.env.API_URL;
  return [];
}
</script>

<style scoped>
.card { color: blue; }
</style>
"#;
        let ext = SvelteVueExtractor {
            lang: Language::Vue,
        };
        let out = ext.extract("Billing.vue", src.as_bytes()).expect("vue");

        let heading = out
            .anchors
            .iter()
            .find(|a| a.text == "Billing Overview")
            .expect("heading");
        assert_eq!(heading.scope, AnchorScope::UiText);
        assert_eq!(heading.line, 2);

        let load_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "loadItems")
            .expect("loadItems");
        assert_eq!(out.symbols[load_idx].kind, SymbolKind::Function);
        assert_eq!(out.symbols[load_idx].start_line, 10);

        let env = out
            .anchors
            .iter()
            .find(|a| a.text == "API_URL")
            .expect("env");
        assert_eq!(env.scope, AnchorScope::ConfigEnv);
        assert_eq!(env.line, 11);
        assert_eq!(env.owner, RawAnchorOwner::SymbolIndex(load_idx));
        assert!(!out.anchors.iter().any(|a| a.text.contains("blue")));
    }

    #[test]
    fn extracts_svelte_multiple_scripts_and_reindexes_owners() {
        let src = r#"<script>
export function firstFn() {
  const a = process.env.FIRST_KEY;
}
</script>

<section>
  <h2>Dashboard</h2>
</section>

<script>
export function secondFn() {
  const b = process.env.SECOND_KEY;
}
</script>
"#;
        let ext = SvelteVueExtractor {
            lang: Language::Svelte,
        };
        let out = ext.extract("Dash.svelte", src.as_bytes()).expect("svelte");

        let first_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "firstFn")
            .expect("firstFn");
        let second_idx = out
            .symbols
            .iter()
            .position(|s| s.name == "secondFn")
            .expect("secondFn");
        assert_eq!(out.symbols[first_idx].start_line, 1);
        assert_eq!(out.symbols[second_idx].start_line, 11);

        let a1 = out
            .anchors
            .iter()
            .find(|a| a.text == "FIRST_KEY")
            .expect("FIRST_KEY");
        assert_eq!(a1.owner, RawAnchorOwner::SymbolIndex(first_idx));

        let a2 = out
            .anchors
            .iter()
            .find(|a| a.text == "SECOND_KEY")
            .expect("SECOND_KEY");
        assert_eq!(a2.owner, RawAnchorOwner::SymbolIndex(second_idx));

        let h2 = out
            .anchors
            .iter()
            .find(|a| a.text == "Dashboard")
            .expect("Dashboard");
        assert_eq!(h2.line, 7);
        assert_eq!(h2.scope, AnchorScope::UiText);
    }

    #[test]
    fn handles_empty_and_malformed_sfc() {
        let ext = SvelteVueExtractor {
            lang: Language::Vue,
        };
        assert!(
            ext.extract("empty.vue", b"")
                .expect("empty")
                .symbols
                .is_empty()
        );
        assert!(
            ext.extract("broken.vue", b"<script>export function x() {")
                .is_ok()
        );
    }
}
