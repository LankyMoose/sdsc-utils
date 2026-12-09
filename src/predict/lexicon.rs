//! Completion lexicon: embedded frequency-ordered word list.
//!
//! Placeholder for predict-v1: word frequencies mined from this repo's own
//! docs (license-clean by construction). Pending replacement with an ESDB /
//! SCOWL size-35+ general list (`en-wl/wordlist`, MIT-like, keep the Copyright
//! notice) ranked by frequency before any merge — see
//! `notes/work/onnx-pivot.md`.

/// Load the embedded word list in frequency order (most common first).
/// Comment (`#`) and blank lines are skipped.
pub fn load_default() -> Vec<String> {
    const WORDS: &str = include_str!("words_seed.txt");
    WORDS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}
