//! Predictive text service (v1: local frequency lexicon + game overlay, no model).
//!
//! Word-complete suggestions for the OSK suggestion strip. Runs entirely
//! offline: a static embedded wordlist plus a runtime overlay of words from
//! the user's game library (refreshed when the OSK opens). No microphone, no
//! STT runtime, no network. A typo-tolerant or ONNX-LM backend can replace
//! [`lexicon`] behind this facade (see `notes/work/onnx-pivot.md`).

pub mod lexicon;

use std::collections::HashSet;
use std::sync::Arc;

/// Frequency-ordered word list. Shared by reference; constructed once.
#[derive(Debug, Clone, Default)]
pub struct Predictor {
    words: Arc<Vec<String>>,
    /// User library words (game titles), most-recently-played first.
    /// Checked before the static list; never committed automatically.
    overlay: Arc<Vec<String>>,
}

/// Cap for overlay words: bounds memory and keeps prefix scans cheap.
pub const OVERLAY_WORD_LIMIT: usize = 512;

impl Predictor {
    pub fn new() -> Self {
        Self {
            words: Arc::new(lexicon::load_default()),
            overlay: Arc::new(Vec::new()),
        }
    }

    #[cfg(test)]
    pub fn with_words(words: Vec<String>) -> Self {
        Self {
            words: Arc::new(words),
            overlay: Arc::new(Vec::new()),
        }
    }

    /// Replace the game-word overlay (titles already ordered by recency).
    pub fn set_overlay(&mut self, words: Vec<String>) {
        self.overlay = Arc::new(words);
    }

    /// Complete `prefix` with up to `limit` longer words: overlay first
    /// (recency order), then the static list (frequency order), deduped.
    /// Matching is case-insensitive; the word equal to the prefix itself is
    /// never suggested (nothing left to complete).
    pub fn suggest(&self, prefix: &str, limit: usize) -> Vec<String> {
        let prefix = prefix.to_lowercase();
        if prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for w in self.overlay.iter().chain(self.words.iter()) {
            if w.len() > prefix.len() && w.starts_with(prefix.as_str()) && seen.insert(w.as_str()) {
                out.push(w.clone());
                if out.len() >= limit {
                    break;
                }
            }
        }
        out
    }
}

/// Extract completion words from game titles, preserving first-seen order
/// (callers pass most-recently-played first) and dropping duplicates.
/// Normalization matches the lexicon: lowercase ASCII alpha with internal
/// apostrophes, length ≥ 2 except `a`/`i`. Tokens without a vowel or made of
/// a single repeated character are dropped — they are almost always numerals
/// or fragments (`II`, `IV`) rather than completable words.
pub fn game_words<'a>(titles: impl Iterator<Item = &'a str>, limit: usize) -> Vec<String> {
    fn usable(w: &str) -> bool {
        if (w.len() < 2 && w != "a" && w != "i") || w.is_empty() {
            return false;
        }
        if !w
            .chars()
            .any(|c| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
        {
            return false;
        }
        // Single repeated character (`ii`, `iii`): numeral, not a word.
        if w.len() > 1 && w.chars().all(|c| c == w.chars().next().unwrap_or(' ')) {
            return false;
        }
        true
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for title in titles {
        for raw in title.split(|c: char| !(c.is_ascii_alphabetic() || c == '\'')) {
            let w = raw.trim_matches('\'').to_lowercase();
            if !usable(&w) || !seen.insert(w.clone()) {
                continue;
            }
            out.push(w);
            if out.len() >= limit {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn predictor() -> Predictor {
        Predictor::with_words(
            [
                "the", "then", "there", "their", "and", "hello", "help", "helmet",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        )
    }

    #[test]
    fn suggest_returns_longer_words_in_order() {
        let out = predictor().suggest("the", 3);
        assert_eq!(out, vec!["then", "there", "their"]);
    }

    #[test]
    fn suggest_skips_the_prefix_itself() {
        let out = predictor().suggest("hello", 3);
        assert!(out.is_empty());
    }

    #[test]
    fn suggest_is_case_insensitive() {
        let out = predictor().suggest("HEL", 3);
        assert_eq!(out, vec!["hello", "help", "helmet"]);
    }

    #[test]
    fn suggest_respects_limit_and_empty() {
        let p = predictor();
        assert_eq!(p.suggest("the", 1), vec!["then"]);
        assert!(p.suggest("", 3).is_empty());
        assert!(p.suggest("the", 0).is_empty());
        assert!(p.suggest("zzz", 3).is_empty());
    }

    #[test]
    fn default_lexicon_loads() {
        let words = lexicon::load_default();
        assert!(words.len() > 1000);
        assert!(words.contains(&"the".to_string()));
        assert!(
            words.iter().all(|w| {
                !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c == '\'')
            })
        );
    }

    #[test]
    fn game_words_split_titles_and_dedupe() {
        let titles = ["Elden Ring", "Hades II", "Don't Starve", "Elden Ring"];
        let out = game_words(titles.iter().copied(), 100);
        assert_eq!(out, vec!["elden", "ring", "hades", "don't", "starve"]);
    }

    #[test]
    fn game_words_respect_limit_and_skip_noise() {
        let titles = ["7 Days to Die!", "A", "x"];
        let out = game_words(titles.iter().copied(), 100);
        // Digits/punctuation split; single letters except a/i are dropped.
        assert_eq!(out, vec!["days", "to", "die", "a"]);
        let capped = game_words(["Alpha Beta Gamma"].iter().copied(), 2);
        assert_eq!(capped, vec!["alpha", "beta"]);
    }

    #[test]
    fn suggest_prefers_overlay_and_dedupes() {
        let mut p = predictor();
        p.set_overlay(vec!["there".to_string(), "theater".to_string()]);
        // Overlay first (recency), then static list, no duplicates.
        let out = p.suggest("the", 4);
        assert_eq!(out, vec!["there", "theater", "then", "their"]);
    }

    #[test]
    fn suggest_without_overlay_matches_static() {
        let p = predictor();
        assert_eq!(p.suggest("the", 2), vec!["then", "there"]);
    }
}
