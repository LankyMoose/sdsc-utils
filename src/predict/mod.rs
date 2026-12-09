//! Predictive text service (v1: local frequency lexicon, no model).
//!
//! Word-complete suggestions for the OSK suggestion strip. Runs entirely
//! offline from an embedded wordlist ordered by frequency; no microphone, no
//! STT runtime, no network. A typo-tolerant or ONNX-LM backend can replace
//! [`lexicon`] behind this facade later (see `notes/work/onnx-pivot.md`).

pub mod lexicon;

use std::sync::Arc;

/// Frequency-ordered word list. Shared by reference; constructed once.
#[derive(Debug, Clone, Default)]
pub struct Predictor {
    words: Arc<Vec<String>>,
}

impl Predictor {
    pub fn new() -> Self {
        Self {
            words: Arc::new(lexicon::load_default()),
        }
    }

    #[cfg(test)]
    pub fn with_words(words: Vec<String>) -> Self {
        Self {
            words: Arc::new(words),
        }
    }

    /// Complete `prefix` with up to `limit` longer words, frequency order.
    /// Matching is case-insensitive; the word equal to the prefix itself is
    /// never suggested (nothing left to complete).
    pub fn suggest(&self, prefix: &str, limit: usize) -> Vec<String> {
        let prefix = prefix.to_lowercase();
        if prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        self.words
            .iter()
            .filter(|w| w.len() > prefix.len() && w.starts_with(prefix.as_str()))
            .take(limit)
            .cloned()
            .collect()
    }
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
}
