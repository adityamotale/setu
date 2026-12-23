//! Deterministic 3-byte trigram extraction for substring matching.
//!
//! Trigrams are extracted from lowercased contiguous runs of alphanumeric and `_` characters so
//! punctuation noise does not bloat the index. Output is sorted, deduplicated, and capped at
//! `MAX_TRIGRAMS_PER_INPUT`.

/// Maximum number of unique trigrams emitted for a single input string.
pub(crate) const MAX_TRIGRAMS_PER_INPUT: usize = 256;

/// Extracts sorted, deduplicated 3-byte trigrams from `input`, capped at
/// `MAX_TRIGRAMS_PER_INPUT`.
///
/// Returns an empty `Vec` if no contiguous alphanumeric/`_` run has at least 3 UTF-8 bytes.
pub(crate) fn extract_trigrams(input: &str) -> Vec<[u8; 3]> {
    let lower = input.to_lowercase();
    let mut trigrams = Vec::new();

    for run in lower.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
        let bytes = run.as_bytes();
        if bytes.len() < 3 {
            continue;
        }
        for window in bytes.windows(3) {
            trigrams.push([window[0], window[1], window[2]]);
        }
    }

    trigrams.sort_unstable();
    trigrams.dedup();
    trigrams.truncate(MAX_TRIGRAMS_PER_INPUT);
    trigrams
}

#[cfg(test)]
mod tests {
    use super::{MAX_TRIGRAMS_PER_INPUT, extract_trigrams};

    #[test]
    fn extracts_sorted_deduplicated_lowercase_trigrams() {
        let out = extract_trigrams("FooFoo");
        assert_eq!(out, vec![*b"foo", *b"ofo", *b"oof"]);
    }

    #[test]
    fn rejects_short_inputs_and_punctuation_runs() {
        assert!(extract_trigrams("").is_empty());
        assert!(extract_trigrams("a").is_empty());
        assert!(extract_trigrams("ab").is_empty());
        assert!(extract_trigrams("a.b.c").is_empty());
    }

    #[test]
    fn enforces_max_trigram_cap() {
        let long_input: String = (0..1000).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let long_varied: String = (0..400).map(|i| format!("t{i:03} ")).collect();
        assert!(extract_trigrams(&long_input).len() <= MAX_TRIGRAMS_PER_INPUT);
        assert_eq!(extract_trigrams(&long_varied).len(), MAX_TRIGRAMS_PER_INPUT);
    }

    #[test]
    fn handles_multibyte_utf8_without_panicking() {
        let out = extract_trigrams("café");
        assert!(!out.is_empty());
    }
}
