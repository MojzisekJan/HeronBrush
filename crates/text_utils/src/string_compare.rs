//! String comparison and glob matching, in case-sensitive and case-insensitive variants.
//!
//! Shared comparison functions take [`CaseSensitivity`]; [`cs`] and [`ci`] provide case-sensitive
//! and case-insensitive entry points.
//!
//! Case folding is ASCII-only for material, entity and property names.
//!
//! Glob matching operates on Unicode characters, so `?` matches one character even when its UTF-8
//! encoding spans multiple bytes.

use std::cmp::Ordering;

/// Whether a comparison distinguishes upper from lower case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseSensitivity {
    /// `'a'` and `'A'` are different characters.
    Sensitive,
    /// `'a'` and `'A'` are the same character.
    Insensitive,
}

impl CaseSensitivity {
    /// Folds a character for comparison under this sensitivity.
    #[inline]
    fn fold(self, c: char) -> char {
        match self {
            CaseSensitivity::Sensitive => c,
            CaseSensitivity::Insensitive => c.to_ascii_lowercase(),
        }
    }

    /// Returns whether the two characters compare equal under this sensitivity.
    #[inline]
    pub fn char_equal(self, a: char, b: char) -> bool {
        self.fold(a) == self.fold(b)
    }

    /// Orders the two characters under this sensitivity.
    #[inline]
    pub fn char_compare(self, a: char, b: char) -> Ordering {
        self.fold(a).cmp(&self.fold(b))
    }
}

/// Returns the number of leading characters the two strings have in common.
pub fn str_mismatch(s1: &str, s2: &str, case: CaseSensitivity) -> usize {
    s1.chars()
        .zip(s2.chars())
        .take_while(|(a, b)| case.char_equal(*a, *b))
        .count()
}

/// Returns whether `haystack` contains `needle`.
///
/// An empty haystack contains no match, including an empty needle. A nonempty haystack contains an
/// empty needle, allowing empty filter patterns.
pub fn str_contains(haystack: &str, needle: &str, case: CaseSensitivity) -> bool {
    if haystack.is_empty() {
        return false;
    }
    if needle.is_empty() {
        return true;
    }

    match case {
        CaseSensitivity::Sensitive => haystack.contains(needle),
        CaseSensitivity::Insensitive => haystack
            .as_bytes()
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle.as_bytes())),
    }
}

/// Returns whether `haystack` starts with `needle`.
pub fn str_is_prefix(haystack: &str, needle: &str, case: CaseSensitivity) -> bool {
    match case {
        CaseSensitivity::Sensitive => haystack.starts_with(needle),
        CaseSensitivity::Insensitive => haystack
            .as_bytes()
            .get(..needle.len())
            .is_some_and(|part| part.eq_ignore_ascii_case(needle.as_bytes())),
    }
}

/// Returns whether `haystack` ends with `needle`.
pub fn str_is_suffix(haystack: &str, needle: &str, case: CaseSensitivity) -> bool {
    match case {
        CaseSensitivity::Sensitive => haystack.ends_with(needle),
        CaseSensitivity::Insensitive => haystack
            .as_bytes()
            .get(haystack.len().saturating_sub(needle.len())..)
            .is_some_and(|part| part.eq_ignore_ascii_case(needle.as_bytes())),
    }
}

/// Lexicographically compares the two strings.
pub fn str_compare(s1: &str, s2: &str, case: CaseSensitivity) -> Ordering {
    let mut a = s1.chars();
    let mut b = s2.chars();
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) => match case.char_compare(x, y) {
                Ordering::Equal => {}
                other => return other,
            },
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return Ordering::Equal,
        }
    }
}

/// Returns whether the two strings are equal.
#[inline]
pub fn str_is_equal(s1: &str, s2: &str, case: CaseSensitivity) -> bool {
    match case {
        CaseSensitivity::Sensitive => s1 == s2,
        CaseSensitivity::Insensitive => s1.eq_ignore_ascii_case(s2),
    }
}

/// Returns whether `s` matches the glob `pattern`.
///
/// The pattern language is the one used for material and entity name matching:
///
/// | pattern | matches |
/// |---|---|
/// | `*` | any sequence of characters, including none |
/// | `?` | exactly one character |
/// | `%` | exactly one digit |
/// | `%*` | any sequence of digits, including none |
/// | `\c` | the literal character `c`, where `c` is one of `*`, `?`, `%` or `\` |
///
/// Any other escape sequence fails the match.
pub fn str_matches_glob(s: &str, pattern: &str, case: CaseSensitivity) -> bool {
    // Literal names and the usual prefix*suffix filter need no scratch storage.
    if !pattern.contains(['?', '%', '\\']) {
        let Some((prefix, suffix)) = pattern.split_once('*') else {
            return str_is_equal(s, pattern, case);
        };
        if !suffix.contains('*') {
            return prefix.len() + suffix.len() <= s.len()
                && str_is_prefix(s, prefix, case)
                && str_is_suffix(s, suffix, case);
        }
    }

    // reachable[i] means the current pattern prefix matches exactly i Unicode
    // characters. Update each entry once per token, even for overlapping stars.
    let mut reachable = vec![false; s.chars().count() + 1];
    reachable[0] = true;
    let mut tokens = pattern.chars().peekable();
    while let Some(token) = tokens.next() {
        let digits = token == '%' && tokens.next_if_eq(&'*').is_some();
        if token == '*' || digits {
            for (i, c) in s.chars().enumerate() {
                reachable[i + 1] |= reachable[i] && (!digits || c.is_ascii_digit());
            }
            continue;
        }
        let literal = if token == '\\' {
            match tokens.next() {
                Some(c @ ('*' | '?' | '%' | '\\')) => c,
                Some(_) => return false,
                None => '\\',
            }
        } else {
            token
        };
        let mut previous = std::mem::replace(&mut reachable[0], false);
        for (next, c) in reachable[1..].iter_mut().zip(s.chars()) {
            let matched = previous
                && match token {
                    '?' => true,
                    '%' => c.is_ascii_digit(),
                    _ => case.char_equal(c, literal),
                };
            previous = std::mem::replace(next, matched);
        }
    }
    reachable[reachable.len() - 1]
}

/// Case-sensitive comparisons.
pub mod cs {
    use super::{CaseSensitivity, Ordering};

    /// The number of leading characters the two strings have in common.
    pub fn str_mismatch(s1: &str, s2: &str) -> usize {
        super::str_mismatch(s1, s2, CaseSensitivity::Sensitive)
    }
    /// Whether `haystack` contains `needle`.
    pub fn str_contains(haystack: &str, needle: &str) -> bool {
        super::str_contains(haystack, needle, CaseSensitivity::Sensitive)
    }
    /// Whether `haystack` starts with `needle`.
    pub fn str_is_prefix(haystack: &str, needle: &str) -> bool {
        super::str_is_prefix(haystack, needle, CaseSensitivity::Sensitive)
    }
    /// Whether `haystack` ends with `needle`.
    pub fn str_is_suffix(haystack: &str, needle: &str) -> bool {
        super::str_is_suffix(haystack, needle, CaseSensitivity::Sensitive)
    }
    /// Lexicographically compares the two strings.
    pub fn str_compare(s1: &str, s2: &str) -> Ordering {
        super::str_compare(s1, s2, CaseSensitivity::Sensitive)
    }
    /// Whether the two strings are equal.
    pub fn str_is_equal(s1: &str, s2: &str) -> bool {
        super::str_is_equal(s1, s2, CaseSensitivity::Sensitive)
    }
    /// Whether `s` matches the glob `pattern`.
    pub fn str_matches_glob(s: &str, pattern: &str) -> bool {
        super::str_matches_glob(s, pattern, CaseSensitivity::Sensitive)
    }
}

/// Case-insensitive comparisons.
pub mod ci {
    use super::{CaseSensitivity, Ordering};

    /// The number of leading characters the two strings have in common.
    pub fn str_mismatch(s1: &str, s2: &str) -> usize {
        super::str_mismatch(s1, s2, CaseSensitivity::Insensitive)
    }
    /// Whether `haystack` contains `needle`.
    pub fn str_contains(haystack: &str, needle: &str) -> bool {
        super::str_contains(haystack, needle, CaseSensitivity::Insensitive)
    }
    /// Whether `haystack` starts with `needle`.
    pub fn str_is_prefix(haystack: &str, needle: &str) -> bool {
        super::str_is_prefix(haystack, needle, CaseSensitivity::Insensitive)
    }
    /// Whether `haystack` ends with `needle`.
    pub fn str_is_suffix(haystack: &str, needle: &str) -> bool {
        super::str_is_suffix(haystack, needle, CaseSensitivity::Insensitive)
    }
    /// Lexicographically compares the two strings.
    pub fn str_compare(s1: &str, s2: &str) -> Ordering {
        super::str_compare(s1, s2, CaseSensitivity::Insensitive)
    }
    /// Whether the two strings are equal.
    pub fn str_is_equal(s1: &str, s2: &str) -> bool {
        super::str_is_equal(s1, s2, CaseSensitivity::Insensitive)
    }
    /// Whether `s` matches the glob `pattern`.
    pub fn str_matches_glob(s: &str, pattern: &str) -> bool {
        super::str_matches_glob(s, pattern, CaseSensitivity::Insensitive)
    }
}

#[test]
fn filters_keep_utf8_boundaries_and_bound_overlapping_stars() {
    assert!(ci::str_contains("část/Foo", "st/f"));
    assert!(!ci::str_contains("část/Foo", "Část"));
    assert!(!ci::str_is_suffix("é", "xé"));
    assert!(!ci::str_matches_glob("é", "é*é"));
    assert!(ci::str_matches_glob("ř123x*", "?%*X\\*"));
    assert!(!ci::str_matches_glob(
        &"a".repeat(80),
        &("*a".repeat(40) + "b")
    ));
    assert!(!cs::str_matches_glob(
        &"1".repeat(80),
        &("%*".repeat(40) + "x")
    ));
}
