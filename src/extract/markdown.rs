//! Zero-crate Markdown extractor emitting `AnchorScope::Docs` anchors.
//!
//! Emits no code symbols so documentation never pollutes symbol search. Tracks fenced code blocks
//! (`` ``` `` / `~~~`) to ignore `#` comments inside examples, and computes exact 0-based
//! `[start_line, end_line]` ranges for each heading section.

use crate::error::Result;
use crate::extract::common::clean_anchor_text;
use crate::traits::LanguageExtractor;
use crate::types::{AnchorScope, ExtractedFile, Language, RawAnchor, RawAnchorOwner};

const MAX_MD_ANCHORS: usize = 48;
const MAX_MD_PARAGRAPHS: usize = 2;

/// Stateless Markdown heading and paragraph extractor.
pub(crate) struct MarkdownExtractor;

impl LanguageExtractor for MarkdownExtractor {
    fn language(&self) -> Language {
        Language::Markdown
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["md", "markdown"]
    }

    fn extract(&self, _path: &str, source: &[u8]) -> Result<ExtractedFile> {
        let Ok(text) = std::str::from_utf8(source) else {
            return Ok(empty_file());
        };
        if text.is_empty() {
            return Ok(empty_file());
        }

        let mut sections: Vec<Section> = Vec::new();
        let mut active_stack: Vec<usize> = Vec::new();
        let mut heading_stack: Vec<(u8, String)> = Vec::new();
        let mut pending: Vec<PendingAnchor> = Vec::new();

        let mut fence: Option<(char, usize)> = None;
        let mut para_lines: Vec<&str> = Vec::new();
        let mut para_start_line: u32 = 0;
        let mut para_count: usize = 0;
        let mut last_line: u32 = 0;

        for (idx, line) in text.lines().enumerate() {
            let line_no = u32::try_from(idx).unwrap_or(u32::MAX);
            last_line = line_no;

            if let Some((fchar, flen)) = fence {
                if is_closing_fence(line, fchar, flen) {
                    fence = None;
                }
                continue;
            }

            if let Some(opened) = parse_opening_fence(line) {
                flush_paragraph(
                    &mut para_lines,
                    para_start_line,
                    current_section_id(&active_stack, &mut sections, line_no),
                    &mut para_count,
                    &mut pending,
                );
                fence = Some(opened);
                continue;
            }

            if let Some((level, raw_heading)) = parse_atx_heading(line) {
                let sec_for_para = active_stack.last().copied();
                if let Some(sec_id) = sec_for_para {
                    flush_paragraph(
                        &mut para_lines,
                        para_start_line,
                        sec_id,
                        &mut para_count,
                        &mut pending,
                    );
                } else if !para_lines.is_empty() {
                    let doc_sec = ensure_doc_section(&mut sections, para_start_line);
                    flush_paragraph(
                        &mut para_lines,
                        para_start_line,
                        doc_sec,
                        &mut para_count,
                        &mut pending,
                    );
                }

                let prev_end = line_no.saturating_sub(1);
                while let Some(&open_id) = active_stack.last() {
                    if sections[open_id].level >= level {
                        sections[open_id].end_line = prev_end;
                        active_stack.pop();
                    } else {
                        break;
                    }
                }
                if let Some(doc_sec) = sections.first_mut()
                    && doc_sec.level == 0
                    && doc_sec.end_line == u32::MAX
                {
                    doc_sec.end_line = prev_end;
                }

                while let Some((lvl, _)) = heading_stack.last() {
                    if *lvl >= level {
                        heading_stack.pop();
                    } else {
                        break;
                    }
                }

                let cleaned = clean_anchor_text(raw_heading).unwrap_or_default();
                let display_title = if cleaned.is_empty() {
                    raw_heading.trim().to_string()
                } else {
                    cleaned.clone()
                };
                heading_stack.push((level, display_title));
                let breadcrumb = heading_stack
                    .iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join(" > ");

                let sec_id = sections.len();
                sections.push(Section {
                    level,
                    breadcrumb,
                    start_line: line_no,
                    end_line: u32::MAX,
                });
                active_stack.push(sec_id);

                if !cleaned.is_empty() && pending.len() < MAX_MD_ANCHORS {
                    pending.push(PendingAnchor {
                        section_id: sec_id,
                        text: cleaned,
                        line: line_no,
                    });
                }
                continue;
            }

            if line.trim().is_empty() {
                if !para_lines.is_empty() {
                    let sec_id = current_section_id(&active_stack, &mut sections, para_start_line);
                    flush_paragraph(
                        &mut para_lines,
                        para_start_line,
                        sec_id,
                        &mut para_count,
                        &mut pending,
                    );
                }
                continue;
            }

            if para_lines.is_empty() {
                para_start_line = line_no;
            }
            para_lines.push(line.trim());
        }

        if !para_lines.is_empty() {
            let sec_id = current_section_id(&active_stack, &mut sections, para_start_line);
            flush_paragraph(
                &mut para_lines,
                para_start_line,
                sec_id,
                &mut para_count,
                &mut pending,
            );
        }

        for sec in &mut sections {
            if sec.end_line == u32::MAX {
                sec.end_line = last_line;
            }
        }

        let anchors = pending
            .into_iter()
            .map(|p| {
                let sec = &sections[p.section_id];
                RawAnchor {
                    owner: RawAnchorOwner::Structural(format!(
                        "{} [L{}-L{}]",
                        sec.breadcrumb,
                        sec.start_line.saturating_add(1),
                        sec.end_line.saturating_add(1)
                    )),
                    scope: AnchorScope::Docs,
                    text: p.text,
                    line: p.line,
                }
            })
            .collect();

        Ok(ExtractedFile {
            symbols: Vec::new(),
            anchors,
            imports: Vec::new(),
        })
    }
}

struct Section {
    level: u8,
    breadcrumb: String,
    start_line: u32,
    end_line: u32,
}

struct PendingAnchor {
    section_id: usize,
    text: String,
    line: u32,
}

fn empty_file() -> ExtractedFile {
    ExtractedFile {
        symbols: Vec::new(),
        anchors: Vec::new(),
        imports: Vec::new(),
    }
}

fn ensure_doc_section(sections: &mut Vec<Section>, start_line: u32) -> usize {
    if let Some(first) = sections.first()
        && first.level == 0
    {
        return 0;
    }
    let idx = sections.len();
    sections.push(Section {
        level: 0,
        breadcrumb: "document".to_string(),
        start_line,
        end_line: u32::MAX,
    });
    idx
}

fn current_section_id(
    active_stack: &[usize],
    sections: &mut Vec<Section>,
    start_line: u32,
) -> usize {
    match active_stack.last().copied() {
        Some(id) => id,
        None => ensure_doc_section(sections, start_line),
    }
}

fn flush_paragraph(
    para_lines: &mut Vec<&str>,
    start_line: u32,
    section_id: usize,
    para_count: &mut usize,
    pending: &mut Vec<PendingAnchor>,
) {
    if para_lines.is_empty() {
        return;
    }
    let joined = para_lines.join(" ");
    para_lines.clear();
    if *para_count >= MAX_MD_PARAGRAPHS || pending.len() >= MAX_MD_ANCHORS {
        return;
    }
    if let Some(cleaned) = clean_anchor_text(&joined) {
        *para_count += 1;
        pending.push(PendingAnchor {
            section_id,
            text: cleaned,
            line: start_line,
        });
    }
}

fn strip_indent_up_to_3(line: &str) -> &str {
    let mut spaces = 0usize;
    let bytes = line.as_bytes();
    while spaces < 3 && spaces < bytes.len() && bytes[spaces] == b' ' {
        spaces += 1;
    }
    &line[spaces..]
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = strip_indent_up_to_3(line);
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 {
        Some((first, count))
    } else {
        None
    }
}

fn is_closing_fence(line: &str, fence_char: char, min_len: usize) -> bool {
    let trimmed = strip_indent_up_to_3(line);
    let count = trimmed.chars().take_while(|&c| c == fence_char).count();
    if count < min_len {
        return false;
    }
    trimmed[count..].trim().is_empty()
}

fn parse_atx_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = strip_indent_up_to_3(line);
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    let after_hashes = if rest.is_empty() {
        rest
    } else {
        rest.strip_prefix(' ').or_else(|| rest.strip_prefix('\t'))?
    };

    let without_trailing_ws = after_hashes.trim_end();
    let core = without_trailing_ws.trim_end_matches('#');
    let heading = if core.len() < without_trailing_ws.len()
        && (core.is_empty() || core.ends_with(' ') || core.ends_with('\t'))
    {
        core.trim()
    } else {
        without_trailing_ws.trim()
    };

    let lvl_u8 = u8::try_from(level).ok()?;
    Some((lvl_u8, heading))
}

#[cfg(test)]
mod tests {
    use super::MarkdownExtractor;
    use crate::traits::LanguageExtractor;
    use crate::types::{AnchorScope, RawAnchorOwner};

    #[test]
    fn extracts_nested_headings_breadcrumbs_and_exact_ranges() {
        let md = "\
# Architecture
Intro text.

## Latency Budgets
Query must stay fast.

### Cold Start
Index loads from disk.

## Storage
Uses TurboStore.
";
        let out = MarkdownExtractor
            .extract("ARCHITECTURE.md", md.as_bytes())
            .expect("extract");
        assert!(out.symbols.is_empty());

        let find_owner = |text: &str| -> String {
            let a = out
                .anchors
                .iter()
                .find(|a| a.text == text)
                .expect("anchor present");
            assert_eq!(a.scope, AnchorScope::Docs);
            match &a.owner {
                RawAnchorOwner::Structural(s) => s.clone(),
                RawAnchorOwner::SymbolIndex(_) => panic!("expected structural owner"),
            }
        };

        assert_eq!(find_owner("Architecture"), "Architecture [L1-L11]");
        assert_eq!(
            find_owner("Latency Budgets"),
            "Architecture > Latency Budgets [L4-L9]"
        );
        assert_eq!(
            find_owner("Cold Start"),
            "Architecture > Latency Budgets > Cold Start [L7-L9]"
        );
        assert_eq!(find_owner("Storage"), "Architecture > Storage [L10-L11]");
    }

    #[test]
    fn ignores_headings_inside_fenced_code_blocks_and_separators() {
        let md = "\
# Guide
```bash
# not a heading
echo ok
```

~~~python
# also not a heading
x = 1
~~~

| Col | Val |
|---|---|
| a | 1 |
";
        let out = MarkdownExtractor
            .extract("GUIDE.md", md.as_bytes())
            .expect("extract");
        assert!(out.symbols.is_empty());
        assert!(!out.anchors.iter().any(|a| a.text.contains("not a heading")));
        assert!(!out.anchors.iter().any(|a| a.text == "---"));
        assert!(out.anchors.iter().any(|a| a.text == "Guide"));
    }

    #[test]
    fn handles_empty_unicode_and_unclosed_fence() {
        let empty = MarkdownExtractor.extract("EMPTY.md", b"").expect("empty");
        assert!(empty.anchors.is_empty());
        assert!(empty.symbols.is_empty());

        let unicode = "# アーキテクチャ\n日本語の説明\n\n```rust\n# unclosed\n";
        let out = MarkdownExtractor
            .extract("UNI.md", unicode.as_bytes())
            .expect("unicode");
        assert_eq!(out.anchors.len(), 2);
        assert_eq!(out.anchors[0].text, "アーキテクチャ");
        assert_eq!(out.anchors[1].text, "日本語の説明");
    }
}
