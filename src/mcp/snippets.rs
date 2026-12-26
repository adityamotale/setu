//! Bounded, UTF-8 safe source-snippet reader for inline 1-based MCP tool output.
//!
//! Reads only the requested line window from disk, rejects likely binary files containing NUL
//! bytes, caps rendered line lengths to prevent token blowups, and degrades gracefully (`None`)
//! when files are missing, unreadable, or outside bounds.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

const MAX_SNIPPET_LINE_CHARS: usize = 220;
const BINARY_PROBE_LINES: u32 = 8;

/// Reads a single trimmed source line at 0-based `line_idx` from `root.join(rel_path)`.
///
/// Returns `None` if the file cannot be opened, appears binary, or lacks `line_idx`.
#[cfg(test)]
fn read_single_line(root: &Path, rel_path: &str, line_idx: u32) -> Option<String> {
    let lines = read_line_range(root, rel_path, line_idx, line_idx, 1)?;
    let (_, text) = lines.into_iter().next()?;
    Some(text.trim().to_string())
}

/// Reads 0-based inclusive line range `start_line..=end_line` from `root.join(rel_path)`,
/// returning `(1_based_line_no, truncated_text)` pairs capped at `max_lines`.
///
/// Lines longer than `MAX_SNIPPET_LINE_CHARS` are truncated at a UTF-8 char boundary with `...`.
/// Trailing `\r`/`\n` are stripped. Returns `None` if the file cannot be read or is binary.
pub(crate) fn read_line_range(
    root: &Path,
    rel_path: &str,
    start_line: u32,
    end_line: u32,
    max_lines: usize,
) -> Option<Vec<(u32, String)>> {
    if max_lines == 0 || end_line < start_line {
        return None;
    }
    let path = root.join(rel_path);
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);

    let want_end = start_line.saturating_add(u32::try_from(max_lines.saturating_sub(1)).ok()?);
    let effective_end = end_line.min(want_end);

    let mut out = Vec::with_capacity(
        usize::try_from(effective_end.saturating_sub(start_line))
            .unwrap_or(0)
            .saturating_add(1)
            .min(max_lines),
    );
    let mut buf = Vec::with_capacity(256);
    let mut cur_line: u32 = 0;

    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        if cur_line < BINARY_PROBE_LINES && buf.contains(&0) {
            return None;
        }
        if cur_line >= start_line && cur_line <= effective_end {
            let trimmed = trim_line_endings(&buf);
            let text = String::from_utf8_lossy(trimmed);
            let capped = cap_chars(&text, MAX_SNIPPET_LINE_CHARS);
            out.push((cur_line.saturating_add(1), capped));
        }
        if cur_line >= effective_end {
            break;
        }
        cur_line = cur_line.saturating_add(1);
    }

    if out.is_empty() { None } else { Some(out) }
}

/// Formats a bounded 1-based code block for a symbol definition (`start_line..=end_line`).
///
/// Appends `  ... (+N more lines)` when the symbol exceeds `max_lines`.
pub(crate) fn format_symbol_snippet(
    root: &Path,
    rel_path: &str,
    start_line: u32,
    end_line: u32,
    max_lines: usize,
) -> Option<String> {
    let lines = read_line_range(root, rel_path, start_line, end_line, max_lines)?;
    let total_lines = usize::try_from(end_line.saturating_sub(start_line))
        .unwrap_or(0)
        .saturating_add(1);
    let mut out = String::with_capacity(lines.len() * 64);
    for (i, (line_no, text)) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{line_no}|{text}"));
    }
    if total_lines > lines.len() {
        let remaining = total_lines - lines.len();
        out.push_str(&format!("\n... (+{remaining} more lines)"));
    }
    Some(out)
}

/// Formats a `±radius` 1-based window centered on 0-based `center_line`.
pub(crate) fn format_anchor_window(
    root: &Path,
    rel_path: &str,
    center_line: u32,
    radius: u32,
) -> Option<String> {
    let start = center_line.saturating_sub(radius);
    let end = center_line.saturating_add(radius);
    let max_lines = usize::try_from(radius)
        .unwrap_or(0)
        .saturating_mul(2)
        .saturating_add(1);
    let lines = read_line_range(root, rel_path, start, end, max_lines)?;
    let mut out = String::with_capacity(lines.len() * 64);
    for (i, (line_no, text)) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{line_no}|{text}"));
    }
    Some(out)
}

/// Merges overlapping `[line - radius ..= line + radius]` windows (0-based inclusive) into sorted,
/// non-overlapping intervals.
pub(crate) fn merge_line_windows(lines: &[u32], radius: u32) -> Vec<(u32, u32)> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut ranges: Vec<(u32, u32)> = lines
        .iter()
        .map(|&l| (l.saturating_sub(radius), l.saturating_add(radius)))
        .collect();
    ranges.sort_unstable_by_key(|&(start, end)| (start, end));

    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut()
            && start <= last.1.saturating_add(1)
        {
            if end > last.1 {
                last.1 = end;
            }
        } else {
            merged.push((start, end));
        }
    }
    merged
}

/// Reads merged `±radius` windows around 0-based `call_lines` from `root.join(rel_path)`,
/// preserving leading indentation verbatim (`<1based_line>|<exact_raw_line>`).
///
/// Adjacent or overlapping windows are merged so lines are never duplicated. Returns
/// `(rendered_text, emitted_code_lines)`, or `None` if the file is unreadable/binary or
/// `max_total_lines` is `0`.
pub(crate) fn format_merged_windows(
    root: &Path,
    rel_path: &str,
    call_lines: &[u32],
    radius: u32,
    max_total_lines: usize,
) -> Option<(String, usize)> {
    if max_total_lines == 0 || call_lines.is_empty() {
        return None;
    }
    let windows = merge_line_windows(call_lines, radius);
    if windows.is_empty() {
        return None;
    }

    let path = root.join(rel_path);
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);

    let last_needed = windows.last()?.1;
    let mut win_idx = 0usize;
    let mut emitted = 0usize;
    let mut last_emitted_line: Option<u32> = None;
    let mut out = String::with_capacity(windows.len() * 128);
    let mut buf = Vec::with_capacity(256);
    let mut cur_line: u32 = 0;

    while cur_line <= last_needed && emitted < max_total_lines && win_idx < windows.len() {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        if cur_line < BINARY_PROBE_LINES && buf.contains(&0) {
            return None;
        }

        while win_idx < windows.len() && cur_line > windows[win_idx].1 {
            win_idx += 1;
        }
        if win_idx < windows.len() {
            let (ws, we) = windows[win_idx];
            if cur_line >= ws && cur_line <= we {
                if let Some(prev) = last_emitted_line {
                    if cur_line > prev.saturating_add(1) {
                        out.push_str("\n  ...");
                    }
                    out.push('\n');
                }
                let raw = trim_line_endings(&buf);
                let text = String::from_utf8_lossy(raw);
                let capped = cap_chars(&text, MAX_SNIPPET_LINE_CHARS);
                out.push_str(&format!("{}|{capped}", cur_line.saturating_add(1)));
                last_emitted_line = Some(cur_line);
                emitted += 1;
            }
        }
        cur_line = cur_line.saturating_add(1);
    }

    if emitted == 0 {
        None
    } else {
        Some((out, emitted))
    }
}

fn trim_line_endings(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    &bytes[..end]
}

fn cap_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.char_indices();
    match chars.nth(max_chars) {
        None => text.to_string(),
        Some((idx, _)) => {
            let mut out = String::with_capacity(idx + 3);
            out.push_str(&text[..idx]);
            out.push_str("...");
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root(label: &str) -> TempDirGuard {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("setu_snippets_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        TempDirGuard(dir)
    }

    #[test]
    fn symbol_snippet_numbers_one_based_and_truncates() {
        let root = temp_root("trunc");
        let mut body = String::new();
        for i in 1..=30 {
            body.push_str(&format!("let x{i} = {i};\n"));
        }
        fs::write(root.0.join("sample.rs"), body).unwrap();

        let snip = format_symbol_snippet(&root.0, "sample.rs", 2, 29, 25).unwrap();
        let lines: Vec<&str> = snip.lines().collect();
        assert_eq!(lines.len(), 26);
        assert_eq!(lines[0], "3|let x3 = 3;");
        assert_eq!(lines[24], "27|let x27 = 27;");
        assert_eq!(lines[25], "... (+3 more lines)");
    }

    #[test]
    fn anchor_window_clamps_at_start_and_eof() {
        let root = temp_root("window");
        fs::write(root.0.join("a.txt"), "l1\nl2\nl3\nl4\nl5\n").unwrap();

        let top = format_anchor_window(&root.0, "a.txt", 0, 3).unwrap();
        assert_eq!(top, "1|l1\n2|l2\n3|l3\n4|l4");

        let bot = format_anchor_window(&root.0, "a.txt", 4, 3).unwrap();
        assert_eq!(bot, "2|l2\n3|l3\n4|l4\n5|l5");
    }

    #[test]
    fn missing_binary_and_long_utf8_lines_handled_safely() {
        let root = temp_root("edge");
        assert!(read_single_line(&root.0, "nope.rs", 0).is_none());

        fs::write(root.0.join("bin.dat"), b"hello\0world\n").unwrap();
        assert!(format_symbol_snippet(&root.0, "bin.dat", 0, 0, 5).is_none());

        let long_utf8 = "é".repeat(250);
        fs::write(root.0.join("utf8.txt"), format!("{long_utf8}\n")).unwrap();
        let line = read_single_line(&root.0, "utf8.txt", 0).unwrap();
        assert!(line.ends_with("..."));
        assert_eq!(line.chars().count(), MAX_SNIPPET_LINE_CHARS + 3);
    }

    #[test]
    fn merged_windows_preserve_indentation_and_deduplicate_overlaps() {
        let root = temp_root("merged");
        let src = (0..15)
            .map(|i| format!("    let v{i} = call({i});\n"))
            .collect::<String>();
        fs::write(root.0.join("m.rs"), src).unwrap();

        // Lines 2 and 4 with radius 2 overlap (0..=4 and 2..=6 -> 0..=6).
        // Line 12 with radius 2 is disjoint (10..=14).
        let (text, count) = format_merged_windows(&root.0, "m.rs", &[4, 12, 2], 2, 50).unwrap();
        assert_eq!(count, 12);
        assert!(text.starts_with("1|    let v0 = call(0);"));
        assert!(text.contains("7|    let v6 = call(6);\n  ...\n11|    let v10 = call(10);"));
        assert_eq!(text.matches("4|    let v3 = call(3);").count(), 1);
        assert!(text.ends_with("15|    let v14 = call(14);"));

        // Cap enforcement stops cleanly at max_total_lines.
        let (capped, cap_count) = format_merged_windows(&root.0, "m.rs", &[2, 12], 2, 4).unwrap();
        assert_eq!(cap_count, 4);
        assert_eq!(capped.lines().count(), 4);
    }
}
