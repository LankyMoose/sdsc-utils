//! Pure version-comparison policy shared by every managed-app DLC feed.
//!
//! Engine and speech runtimes version their manifests dotted-numeric
//! (`1.0.1`, `2.0.3`); speech models are id-based and compare by identity
//! at the call site. Non-numeric versions (including empty/`dev`) never
//! claim an update.

use std::cmp::Ordering;

/// True when `candidate` is a strictly newer dotted version than `current`.
/// Non-numeric versions (including empty/"dev") never claim an update.
pub fn version_is_newer(candidate: &str, current: &str) -> bool {
    matches!(
        compare_versions(candidate, current),
        Some(Ordering::Greater)
    )
}

fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let a = version_numbers(a)?;
    let b = version_numbers(b)?;
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            Ordering::Equal => {}
            other => return Some(other),
        }
    }
    Some(Ordering::Equal)
}

fn version_numbers(raw: &str) -> Option<Vec<u64>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let numbers: Vec<u64> = raw
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    (!numbers.is_empty()).then_some(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_versions_compare_numerically() {
        assert!(version_is_newer("1.0.1", "1.0.0"));
        assert!(version_is_newer("1.1", "1.0.9"));
        assert!(version_is_newer("v2.0.3", "v1.99.99"));
        assert!(version_is_newer("qa-2", "qa-1"));
        assert!(!version_is_newer("1.0.0", "1.0.0"));
        assert!(!version_is_newer("1.0.0", "1.0.1"));
        assert!(!version_is_newer("", "1.0.0"));
        assert!(!version_is_newer("dev", "1.0.0"));
    }
}
