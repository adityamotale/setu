//! UTF-8 byte offset <-> LSP UTF-16 position conversion and RFC 3986 `file://` URI codecs.
//!
//! All line numbers are 0-based `u32`. Line content excludes trailing `\r`/`\n` terminators;
//! positions targeting a terminator or past EOL clamp to the line's content end. Mid-codepoint
//! UTF-8 byte offsets and mid-surrogate UTF-16 offsets return `None`.

use std::path::{Path, PathBuf};

use crate::error::{Result, SetuError};

/// 0-based LSP position (`character` counts UTF-16 code units from line start).
#[allow(dead_code)] // Staged for Task 9b/9c
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LspPosition {
    pub(crate) line: u32,
    pub(crate) character: u32,
}

/// Half-open LSP range `[start, end)`.
#[allow(dead_code)] // Staged for Task 9b/9c
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LspRange {
    pub(crate) start: LspPosition,
    pub(crate) end: LspPosition,
}

/// Precomputed 0-based line-start byte offsets for fast coordinate conversion.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    /// Indexes `\n` and `\r\n` line breaks in `source`.
    ///
    /// Empty files have one line starting at byte 0. A trailing newline starts a final empty line.
    #[allow(dead_code)] // Staged for Task 9b/9c
    pub(crate) fn new(source: &str) -> Self {
        let mut line_starts = vec![0];
        for (idx, byte) in source.as_bytes().iter().enumerate() {
            if *byte == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self { line_starts }
    }

    /// Number of lines in the indexed buffer (always >= 1, saturating at `u32::MAX`).
    #[allow(dead_code)] // Staged for Task 9b/9c
    pub(crate) fn line_count(&self) -> u32 {
        u32::try_from(self.line_starts.len()).unwrap_or(u32::MAX)
    }

    /// Converts a UTF-8 byte offset in `source` to an LSP UTF-16 position.
    ///
    /// Returns `None` when `byte_offset > source.len()` or lands inside a UTF-8 codepoint.
    #[allow(dead_code)] // Staged for Task 9b/9c
    pub(crate) fn byte_offset_to_lsp(
        &self,
        source: &str,
        byte_offset: usize,
    ) -> Option<LspPosition> {
        if byte_offset > source.len() || !source.is_char_boundary(byte_offset) {
            return None;
        }
        let line_idx = self
            .line_starts
            .partition_point(|&start| start <= byte_offset)
            .saturating_sub(1);
        let line_start = self.line_starts[line_idx];
        let content_end = self.line_content_end(source, line_idx);
        let clamped_end = byte_offset.min(content_end);
        let prefix = source.get(line_start..clamped_end)?;
        let mut character: u32 = 0;
        for ch in prefix.chars() {
            character = character.checked_add(ch.len_utf16() as u32)?;
        }
        Some(LspPosition {
            line: u32::try_from(line_idx).ok()?,
            character,
        })
    }

    /// Converts an LSP UTF-16 position to a UTF-8 byte offset in `source`.
    ///
    /// Returns `None` if `pos.line >= self.line_count()` or if `pos.character` falls strictly
    /// inside a UTF-16 surrogate pair. Characters past line content end clamp to content end.
    #[allow(dead_code)] // Staged for Task 9b/9c
    pub(crate) fn lsp_to_byte_offset(&self, source: &str, pos: LspPosition) -> Option<usize> {
        let line_idx = usize::try_from(pos.line).ok()?;
        let line_start = *self.line_starts.get(line_idx)?;
        let content_end = self.line_content_end(source, line_idx);
        let content = source.get(line_start..content_end)?;

        let mut utf16_acc: u32 = 0;
        for (rel_byte, ch) in content.char_indices() {
            if utf16_acc == pos.character {
                return Some(line_start + rel_byte);
            }
            let width = ch.len_utf16() as u32;
            let next = utf16_acc.checked_add(width)?;
            if pos.character < next {
                return None;
            }
            utf16_acc = next;
        }
        Some(content_end)
    }

    /// Converts a Tree-sitter `(row, col_byte)` coordinate to an LSP UTF-16 position.
    #[allow(dead_code)] // Staged for Task 9b/9c
    pub(crate) fn line_col_byte_to_lsp(
        &self,
        source: &str,
        line: u32,
        col_byte: u32,
    ) -> Option<LspPosition> {
        let line_idx = usize::try_from(line).ok()?;
        let line_start = *self.line_starts.get(line_idx)?;
        let raw_end = self
            .line_starts
            .get(line_idx + 1)
            .copied()
            .unwrap_or(source.len());
        let byte_offset = line_start.checked_add(usize::try_from(col_byte).ok()?)?;
        if byte_offset > raw_end {
            return None;
        }
        self.byte_offset_to_lsp(source, byte_offset)
    }

    fn line_content_end(&self, source: &str, line_idx: usize) -> usize {
        let start = self.line_starts[line_idx];
        let mut end = self
            .line_starts
            .get(line_idx + 1)
            .copied()
            .unwrap_or(source.len());
        let bytes = source.as_bytes();
        if end > start && bytes[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && bytes[end - 1] == b'\r' {
            end -= 1;
        }
        end
    }
}

/// Converts an absolute filesystem path into an RFC 3986 `file://` URI.
///
/// Rejects relative paths and non-UTF-8 paths with `SetuError::Lsp`.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn path_to_file_uri(path: &Path) -> Result<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| SetuError::Lsp(format!("non-UTF-8 path: {}", path.display())))?;
    path_str_to_file_uri(raw)
}

fn path_str_to_file_uri(raw: &str) -> Result<String> {
    if is_windows_drive_path(raw) {
        let mut out = String::with_capacity("file:///".len() + raw.len());
        out.push_str("file:///");
        let bytes = raw.as_bytes();
        out.push(bytes[0] as char);
        out.push(':');
        for &byte in &bytes[2..] {
            let ch = if byte == b'\\' { b'/' } else { byte };
            encode_uri_byte(ch, &mut out);
        }
        return Ok(out);
    }

    if !raw.starts_with('/') {
        return Err(SetuError::Lsp(format!(
            "cannot convert relative path to file URI: {raw}"
        )));
    }

    let mut out = String::with_capacity("file://".len() + raw.len());
    out.push_str("file://");
    for &byte in raw.as_bytes() {
        encode_uri_byte(byte, &mut out);
    }
    Ok(out)
}

/// Parses a `file://` URI (empty host or `localhost`) into a filesystem path.
///
/// Rejects other schemes, non-local hosts, malformed `%XX` escapes, and invalid UTF-8.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn file_uri_to_path(uri: &str) -> Result<PathBuf> {
    let rest = uri
        .strip_prefix("file://")
        .ok_or_else(|| SetuError::Lsp(format!("expected file:// URI, got: {uri}")))?;

    let path_start = rest
        .find('/')
        .ok_or_else(|| SetuError::Lsp(format!("file URI missing path component: {uri}")))?;
    let host = &rest[..path_start];
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return Err(SetuError::Lsp(format!(
            "unsupported host '{host}' in file URI: {uri}"
        )));
    }

    let decoded = percent_decode(&rest[path_start..])?;
    let path_str = String::from_utf8(decoded)
        .map_err(|_| SetuError::Lsp(format!("file URI contains invalid UTF-8: {uri}")))?;

    let normalized = if path_str.starts_with('/')
        && let Some(stripped) = path_str.get(1..)
        && is_windows_drive_prefix(stripped)
    {
        stripped.to_string()
    } else {
        path_str
    };
    Ok(PathBuf::from(normalized))
}

fn is_windows_drive_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn is_windows_drive_prefix(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/')
}

fn encode_uri_byte(byte: u8, out: &mut String) {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
        out.push(byte as char);
    } else {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        out.push('%');
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn percent_decode(input: &str) -> Result<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(SetuError::Lsp(format!(
                    "truncated percent-escape in file URI: {input}"
                )));
            }
            let hi = hex_value(bytes[i + 1]).ok_or_else(|| {
                SetuError::Lsp(format!("invalid percent-escape in file URI: {input}"))
            })?;
            let lo = hex_value(bytes[i + 2]).ok_or_else(|| {
                SetuError::Lsp(format!("invalid percent-escape in file URI: {input}"))
            })?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Ok(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 0x0a),
        b'A'..=b'F' => Some(byte - b'A' + 0x0a),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        LineIndex, LspPosition, LspRange, file_uri_to_path, path_str_to_file_uri, path_to_file_uri,
    };
    use crate::error::SetuError;

    #[test]
    fn utf8_and_utf16_round_trips() {
        // ASCII + 2-byte (é) + 3-byte (漢) + 4-byte surrogate pair (🦀)
        let src = "aé漢🦀b\nnext";
        let idx = LineIndex::new(src);
        assert_eq!(idx.line_count(), 2);

        let cases = [
            (
                0,
                LspPosition {
                    line: 0,
                    character: 0,
                },
            ),
            (
                1,
                LspPosition {
                    line: 0,
                    character: 1,
                },
            ),
            (
                3,
                LspPosition {
                    line: 0,
                    character: 2,
                },
            ),
            (
                6,
                LspPosition {
                    line: 0,
                    character: 3,
                },
            ),
            (
                10,
                LspPosition {
                    line: 0,
                    character: 5,
                },
            ),
            (
                11,
                LspPosition {
                    line: 0,
                    character: 6,
                },
            ),
            (
                12,
                LspPosition {
                    line: 1,
                    character: 0,
                },
            ),
            (
                16,
                LspPosition {
                    line: 1,
                    character: 4,
                },
            ),
        ];

        for (byte_off, pos) in cases {
            assert_eq!(idx.byte_offset_to_lsp(src, byte_off), Some(pos));
            assert_eq!(idx.lsp_to_byte_offset(src, pos), Some(byte_off));
        }

        // Mid-character UTF-8 byte offsets return None
        assert_eq!(idx.byte_offset_to_lsp(src, 2), None); // inside é
        assert_eq!(idx.byte_offset_to_lsp(src, 4), None); // inside 漢
        assert_eq!(idx.byte_offset_to_lsp(src, 7), None); // inside 🦀
        assert_eq!(idx.byte_offset_to_lsp(src, src.len() + 1), None);

        // Mid-surrogate UTF-16 offset returns None (🦀 starts at char 3, width 2)
        assert_eq!(
            idx.lsp_to_byte_offset(
                src,
                LspPosition {
                    line: 0,
                    character: 4
                }
            ),
            None
        );

        // Past-EOL character clamps to line content end
        assert_eq!(
            idx.lsp_to_byte_offset(
                src,
                LspPosition {
                    line: 0,
                    character: 99
                }
            ),
            Some(11)
        );
        // Out-of-range line returns None
        assert_eq!(
            idx.lsp_to_byte_offset(
                src,
                LspPosition {
                    line: 2,
                    character: 0
                }
            ),
            None
        );

        // Tree-sitter helper
        assert_eq!(
            idx.line_col_byte_to_lsp(src, 0, 10),
            Some(LspPosition {
                line: 0,
                character: 5
            })
        );
        assert_eq!(idx.line_col_byte_to_lsp(src, 0, 2), None);
        assert_eq!(idx.line_col_byte_to_lsp(src, 0, 99), None);
        assert_eq!(idx.line_col_byte_to_lsp(src, 5, 0), None);
    }

    #[test]
    fn crlf_empty_and_trailing_newline() {
        let empty = "";
        let eidx = LineIndex::new(empty);
        assert_eq!(eidx.line_count(), 1);
        assert_eq!(
            eidx.byte_offset_to_lsp(empty, 0),
            Some(LspPosition {
                line: 0,
                character: 0
            })
        );
        assert_eq!(
            eidx.lsp_to_byte_offset(
                empty,
                LspPosition {
                    line: 0,
                    character: 0
                }
            ),
            Some(0)
        );

        let crlf = "hi\r\n🦀\r\n";
        let cidx = LineIndex::new(crlf);
        assert_eq!(cidx.line_count(), 3);
        // Offset 2 is '\r', 3 is '\n': both clamp to content end of line 0 (char 2)
        assert_eq!(
            cidx.byte_offset_to_lsp(crlf, 2),
            Some(LspPosition {
                line: 0,
                character: 2
            })
        );
        assert_eq!(
            cidx.byte_offset_to_lsp(crlf, 3),
            Some(LspPosition {
                line: 0,
                character: 2
            })
        );
        // Line 1 starts at byte 4 (🦀 = 4 bytes, 2 UTF-16 units)
        assert_eq!(
            cidx.byte_offset_to_lsp(crlf, 4),
            Some(LspPosition {
                line: 1,
                character: 0
            })
        );
        assert_eq!(
            cidx.byte_offset_to_lsp(crlf, 8),
            Some(LspPosition {
                line: 1,
                character: 2
            })
        );
        assert_eq!(
            cidx.lsp_to_byte_offset(
                crlf,
                LspPosition {
                    line: 1,
                    character: 50
                }
            ),
            Some(8)
        );
        // Trailing newline creates empty line 2
        assert_eq!(
            cidx.byte_offset_to_lsp(crlf, crlf.len()),
            Some(LspPosition {
                line: 2,
                character: 0
            })
        );
        assert_eq!(
            cidx.lsp_to_byte_offset(
                crlf,
                LspPosition {
                    line: 2,
                    character: 0
                }
            ),
            Some(crlf.len())
        );

        let range = LspRange {
            start: LspPosition {
                line: 1,
                character: 0,
            },
            end: LspPosition {
                line: 1,
                character: 2,
            },
        };
        assert_eq!(range.start.line, 1);
    }

    #[test]
    fn file_uri_round_trips_and_errors() {
        let unix_cases = [
            ("/tmp/repo/src/main.rs", "file:///tmp/repo/src/main.rs"),
            (
                "/tmp/my repo/a#b?c%20[1].rs",
                "file:///tmp/my%20repo/a%23b%3Fc%2520%5B1%5D.rs",
            ),
            (
                "/tmp/日本語/🦀.rs",
                "file:///tmp/%E6%97%A5%E6%9C%AC%E8%AA%9E/%F0%9F%A6%80.rs",
            ),
        ];

        for (raw_path, expected_uri) in unix_cases {
            let uri = path_to_file_uri(Path::new(raw_path)).unwrap();
            assert_eq!(uri, expected_uri);
            let parsed = file_uri_to_path(&uri).unwrap();
            assert_eq!(parsed, Path::new(raw_path));
        }

        // localhost host accepted
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/hello%20world.rs").unwrap(),
            Path::new("/tmp/hello world.rs")
        );

        // Windows drive paths
        assert_eq!(
            path_str_to_file_uri(r"C:\dir\my file.rs").unwrap(),
            "file:///C:/dir/my%20file.rs"
        );
        assert_eq!(
            path_str_to_file_uri("C:/dir/my file.rs").unwrap(),
            "file:///C:/dir/my%20file.rs"
        );
        assert_eq!(
            file_uri_to_path("file:///C:/dir/my%20file.rs").unwrap(),
            Path::new("C:/dir/my file.rs")
        );

        // Negative cases
        assert!(matches!(
            path_to_file_uri(Path::new("relative/file.rs")),
            Err(SetuError::Lsp(_))
        ));
        assert!(matches!(
            file_uri_to_path("http://example.com/a.rs"),
            Err(SetuError::Lsp(_))
        ));
        assert!(matches!(
            file_uri_to_path("file://remote.host/a.rs"),
            Err(SetuError::Lsp(_))
        ));
        assert!(matches!(
            file_uri_to_path("file:///tmp/bad%ZZ.rs"),
            Err(SetuError::Lsp(_))
        ));
        assert!(matches!(
            file_uri_to_path("file:///tmp/trunc%2"),
            Err(SetuError::Lsp(_))
        ));
    }
}
