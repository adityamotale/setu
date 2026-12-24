//! Lightweight import-graph centrality scoring for symbol ranking and repo orientation.
//!
//! Scores are normalized logarithmically to `[0.0, 1.0]` based on unique inbound file references.
//! Generic entry-point stems (`mod`, `index`, `init`, `__init__`, `lib`, `main`) are never
//! indexed as bare single-segment keys to avoid false edges across unrelated modules.

use std::collections::{HashMap, HashSet};

use crate::types::FileId;

const GENERIC_STEMS: &[&str] = &["__init__", "index", "init", "lib", "main", "mod"];

/// Input record describing one file and the raw import specifiers extracted from it.
pub(crate) struct FileImportInput<'a> {
    pub(crate) file_id: FileId,
    pub(crate) rel_path: &'a str,
    pub(crate) imports: &'a [String],
}

/// Computes normalized inbound import-graph centrality in `[0.0, 1.0]` for each file.
///
/// Self-references are ignored and multiple imports from the same source file to the same target
/// file count as a single inbound edge. When no edges resolve, every file scores `0.0`.
pub(crate) fn compute_file_centrality(files: &[FileImportInput<'_>]) -> HashMap<FileId, f32> {
    let mut scores: HashMap<FileId, f32> = HashMap::with_capacity(files.len());
    if files.is_empty() {
        return scores;
    }

    let mut key_map: HashMap<String, Vec<FileId>> = HashMap::new();
    for file in files {
        scores.insert(file.file_id, 0.0);
        register_file_keys(&mut key_map, file.file_id, file.rel_path);
    }

    let mut edges: HashSet<(FileId, FileId)> = HashSet::new();
    let mut in_degree: HashMap<FileId, usize> = HashMap::new();

    for file in files {
        for raw_import in file.imports {
            let candidates = normalize_import_candidates(raw_import);
            for candidate in candidates {
                if let Some(targets) = key_map.get(&candidate) {
                    for &target in targets {
                        if target != file.file_id && edges.insert((file.file_id, target)) {
                            *in_degree.entry(target).or_insert(0) += 1;
                        }
                    }
                    break;
                }
            }
        }
    }

    let max_in_degree = in_degree.values().copied().max().unwrap_or(0);
    if max_in_degree == 0 {
        return scores;
    }

    let denom = (1.0_f32 + max_in_degree as f32).ln();
    for (file_id, deg) in in_degree {
        let score = (1.0_f32 + deg as f32).ln() / denom;
        scores.insert(file_id, score.clamp(0.0, 1.0));
    }

    scores
}

/// Adjusts a file's centrality score for a specific symbol's visibility and test status.
///
/// Test symbols are penalized by `0.25x`; non-test public symbols receive a `+0.15` boost. The
/// result is clamped to `[0.0, 1.0]`.
#[allow(dead_code)]
pub(crate) fn score_symbol_centrality(file_centrality: f32, is_public: bool, is_test: bool) -> f32 {
    let base = file_centrality.clamp(0.0, 1.0);
    if is_test {
        (base * 0.25).clamp(0.0, 1.0)
    } else if is_public {
        (base + 0.15).clamp(0.0, 1.0)
    } else {
        base
    }
}

fn register_file_keys(key_map: &mut HashMap<String, Vec<FileId>>, file_id: FileId, rel_path: &str) {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    let without_ext = strip_extension(trimmed);
    let segments: Vec<&str> = without_ext.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return;
    }

    let stem = segments[segments.len() - 1];
    let is_generic = GENERIC_STEMS.binary_search(&stem).is_ok();

    for start in 0..segments.len() {
        let key = segments[start..].join("/");
        if start == segments.len() - 1 && is_generic {
            continue;
        }
        key_map.entry(key).or_default().push(file_id);
    }

    if is_generic && segments.len() >= 2 {
        let parent_segments = &segments[..segments.len() - 1];
        for start in 0..parent_segments.len() {
            let key = parent_segments[start..].join("/");
            key_map.entry(key).or_default().push(file_id);
        }
    }
}

fn strip_extension(path: &str) -> &str {
    match path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') && !stem.is_empty() => stem,
        _ => path,
    }
}

fn normalize_import_candidates(raw: &str) -> Vec<String> {
    let mut s = raw
        .trim()
        .trim_end_matches(';')
        .trim_matches(|c| c == '"' || c == '\'');
    if let Some(rest) = s.strip_prefix("from ") {
        s = rest.split_whitespace().next().unwrap_or(rest);
    } else if let Some(rest) = s.strip_prefix("import ") {
        s = rest.split_whitespace().next().unwrap_or(rest);
    } else if let Some(rest) = s.strip_prefix("use ") {
        s = rest.trim();
    }

    let s = s
        .trim_start_matches("crate::")
        .trim_start_matches("self::")
        .trim_start_matches("super::");

    let slash = s.replace("::", "/").replace('\\', "/");
    let cleaned = slash
        .trim_start_matches("./")
        .trim_start_matches("../")
        .trim_start_matches('/')
        .trim_end_matches("/*")
        .trim_end_matches('/');

    let mut parts: Vec<String> = Vec::new();
    let dotted = if !cleaned.contains('/') && cleaned.contains('.') {
        cleaned.replace('.', "/")
    } else {
        strip_extension(cleaned).to_string()
    };

    let segs: Vec<&str> = dotted
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .collect();

    if segs.is_empty() {
        return parts;
    }

    // Full path first, then progressively shorter suffixes (e.g. `io/reader`, then `reader`).
    for end in (1..=segs.len()).rev() {
        let full = segs[..end].join("/");
        if !parts.contains(&full) {
            parts.push(full);
        }
        if end == segs.len() && segs.len() > 1 {
            let last = segs[segs.len() - 1];
            if GENERIC_STEMS.binary_search(&last).is_err() {
                let s_last = last.to_string();
                if !parts.contains(&s_last) {
                    parts.push(s_last);
                }
            }
        }
    }

    parts
}

#[cfg(test)]
mod tests {
    use super::{FileImportInput, compute_file_centrality, score_symbol_centrality};
    use crate::types::FileId;

    #[test]
    fn hub_scores_one_and_leaf_scores_zero() {
        let imports_a = ["crate::types::FileId".to_string()];
        let imports_b = [
            "crate::types::Symbol".to_string(),
            "crate::types::Anchor".to_string(),
        ];
        let files = vec![
            FileImportInput {
                file_id: FileId(1),
                rel_path: "src/types.rs",
                imports: &[],
            },
            FileImportInput {
                file_id: FileId(2),
                rel_path: "src/a.rs",
                imports: &imports_a,
            },
            FileImportInput {
                file_id: FileId(3),
                rel_path: "src/b.rs",
                imports: &imports_b,
            },
            FileImportInput {
                file_id: FileId(4),
                rel_path: "src/leaf.rs",
                imports: &[],
            },
        ];

        let scores = compute_file_centrality(&files);
        assert_eq!(scores[&FileId(1)], 1.0);
        assert_eq!(scores[&FileId(4)], 0.0);
    }

    #[test]
    fn handles_empty_zero_imports_self_imports_and_duplicates() {
        assert!(compute_file_centrality(&[]).is_empty());

        let imports_a = ["crate::a".to_string()];
        let files = vec![
            FileImportInput {
                file_id: FileId(1),
                rel_path: "src/a.rs",
                imports: &imports_a,
            },
            FileImportInput {
                file_id: FileId(2),
                rel_path: "src/b.rs",
                imports: &[],
            },
        ];
        let scores = compute_file_centrality(&files);
        assert_eq!(scores[&FileId(1)], 0.0);
        assert_eq!(scores[&FileId(2)], 0.0);
        assert!(!scores[&FileId(1)].is_nan());
    }

    #[test]
    fn generic_stem_does_not_match_unrelated_files() {
        let imports_web = ["./mod".to_string()];
        let files = vec![
            FileImportInput {
                file_id: FileId(1),
                rel_path: "src/io/mod.rs",
                imports: &[],
            },
            FileImportInput {
                file_id: FileId(2),
                rel_path: "src/web/index.ts",
                imports: &imports_web,
            },
        ];
        let scores = compute_file_centrality(&files);
        assert_eq!(scores[&FileId(1)], 0.0);
        assert_eq!(scores[&FileId(2)], 0.0);
    }

    #[test]
    fn symbol_centrality_applies_public_boost_and_test_penalty() {
        assert!((score_symbol_centrality(0.5, false, false) - 0.5).abs() < 1e-6);
        assert!((score_symbol_centrality(0.5, true, false) - 0.65).abs() < 1e-6);
        assert!((score_symbol_centrality(0.95, true, false) - 1.0).abs() < 1e-6);
        assert!((score_symbol_centrality(0.8, true, true) - 0.2).abs() < 1e-6);
        assert_eq!(score_symbol_centrality(-1.0, false, false), 0.0);
        assert_eq!(score_symbol_centrality(2.0, false, false), 1.0);
    }
}
