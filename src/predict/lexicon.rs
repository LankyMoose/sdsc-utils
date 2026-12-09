//! Completion lexicon: frequency-ordered English word list.
//!
//! Source: English Speller Database (ESDB), `en-wl/wordlist`
//! release rel-2026.02.25 (`hunspell-en_US-large.dic`, American English),
//! ranked by frequency in this repo's docs, then alphabetical.
//! Copyright 2000-2026 by Kevin Atkinson; MIT-like terms — keep the attribution
//! header in `words.txt` on any copy. See `notes/work/onnx-pivot.md`.

/// Load the embedded word list in frequency order (most common first).
/// Comment (`#`) and blank lines are skipped.
pub fn load_default() -> Vec<String> {
    const WORDS: &str = include_str!("words.txt");
    WORDS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}
