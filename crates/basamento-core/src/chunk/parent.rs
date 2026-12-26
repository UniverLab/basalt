//! Parents: whole neighbouring passages of one section, which a result returns.
//!
//! Passages are cut first; this module only decides which consecutive passages form a parent.
//! Both functions are pure, so the borders can be tested without a store or a model.

use std::ops::Range;

use crate::contract::Measure;
use crate::error::Result;

/// Groups consecutive items into parents, from the start, measuring the text the parent would
/// have: the items joined with the repeated `overlap` left out. A new parent opens when the key
/// (the heading path, or the page run of a PDF) changes, or when the next item would take the
/// joined text over `max`. An item is never split, so an item over `max` forms a parent of its
/// own.
pub fn group_joined<T>(
    items: &[T],
    max: usize,
    key: impl Fn(&T) -> &str,
    text: impl Fn(&T) -> &str,
    overlap: usize,
    measure: &dyn Measure,
) -> Result<Vec<Range<usize>>> {
    let Some(first) = items.first() else {
        return Ok(Vec::new());
    };
    let mut parents = Vec::new();
    let mut start = 0;
    let mut start_item = first;
    let mut joined = text(first).to_owned();
    for (index, item) in items.iter().enumerate().skip(1) {
        if key(item) != key(start_item) {
            parents.push(start..index);
            start = index;
            start_item = item;
            joined = text(item).to_owned();
            continue;
        }
        let candidate = join_text(&joined, text(item), overlap, measure)?;
        if measure.size(&candidate)? <= max {
            joined = candidate;
        } else {
            parents.push(start..index);
            start = index;
            start_item = item;
            joined = text(item).to_owned();
        }
    }
    parents.push(start..items.len());
    Ok(parents)
}

/// The heading path a parent shares: the leading headings that every one of its passages has.
/// A parent of one section keeps that section's path; one spanning sections keeps only the
/// headings they have in common, so it never claims a section it does not wholly cover.
#[must_use]
pub fn shared_path(paths: &[&str]) -> String {
    let mut shared: Vec<&str> = paths
        .first()
        .map(|path| path.split(" > ").collect())
        .unwrap_or_default();
    for path in paths.iter().skip(1) {
        let other: Vec<&str> = path.split(" > ").collect();
        let common = shared
            .iter()
            .zip(&other)
            .take_while(|(left, right)| left == right)
            .count();
        shared.truncate(common);
    }
    shared.join(" > ")
}

/// The text of a parent: `prev`, then `next` without the first part it shares with the end of
/// `prev`. The shared part is the longest one that matches and measures at most `overlap` in
/// the chunk unit.
pub fn join_text(prev: &str, next: &str, overlap: usize, measure: &dyn Measure) -> Result<String> {
    let shared = shared_prefix(prev, next, overlap, measure)?;
    let rest = next.get(shared..).unwrap_or("");
    if rest.is_empty() {
        Ok(prev.to_owned())
    } else {
        Ok(format!("{prev}\n\n{rest}"))
    }
}

/// Bytes of `next` to leave out because they repeat the end of `prev`. The candidates are the
/// prefixes of `next` that are also suffixes of `prev`; the longest one whose size is at most
/// `overlap` wins. Matching lengths are the borders of the longest match, so only those are
/// measured.
fn shared_prefix(prev: &str, next: &str, overlap: usize, measure: &dyn Measure) -> Result<usize> {
    if overlap == 0 || next.is_empty() {
        return Ok(0);
    }
    let pattern: Vec<char> = next.chars().collect();
    let text: Vec<char> = prev.chars().collect();
    let lps = prefix_function(&pattern);
    let longest = suffix_match(&pattern, &lps, &text);
    if longest == 0 {
        return Ok(0);
    }
    let bounds: Vec<usize> = next
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(next.len()))
        .collect();
    let mut len = longest;
    while len > 0 {
        let Some(&byte) = bounds.get(len) else {
            break;
        };
        let prefix = next.get(..byte).unwrap_or(next);
        if measure.size(prefix)? <= overlap {
            return Ok(byte);
        }
        len = lps.get(len - 1).copied().unwrap_or(0);
    }
    Ok(0)
}

/// The Knuth-Morris-Pratt failure table of `pattern`.
fn prefix_function(pattern: &[char]) -> Vec<usize> {
    let mut lps = vec![0; pattern.len()];
    let mut len = 0;
    for (index, c) in pattern.iter().enumerate().skip(1) {
        while len > 0 && pattern.get(len) != Some(c) {
            len = lps.get(len - 1).copied().unwrap_or(0);
        }
        if pattern.get(len) == Some(c) {
            len += 1;
        }
        if let Some(slot) = lps.get_mut(index) {
            *slot = len;
        }
    }
    lps
}

/// Length in characters of the longest prefix of `pattern` that is a suffix of `text`.
fn suffix_match(pattern: &[char], lps: &[usize], text: &[char]) -> usize {
    let mut matched = 0;
    for c in text {
        while matched > 0 && pattern.get(matched) != Some(c) {
            matched = lps.get(matched - 1).copied().unwrap_or(0);
        }
        if pattern.get(matched) == Some(c) {
            matched += 1;
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::{group_joined, join_text, shared_path, Result};
    use crate::chunk::Chars;
    use crate::contract::Measure;
    use std::ops::Range;

    /// Counts whitespace-separated words, to prove the overlap is measured in the chunk unit.
    struct Words;

    impl Measure for Words {
        fn size(&self, text: &str) -> Result<usize> {
            Ok(text.split_whitespace().count())
        }
    }

    #[test]
    fn a_parent_of_one_section_keeps_its_path() {
        assert_eq!(shared_path(&["A > B", "A > B"]), "A > B");
    }

    #[test]
    fn a_parent_across_sections_keeps_the_common_headings_only() {
        assert_eq!(shared_path(&["A > B", "A > C > D"]), "A");
    }

    #[test]
    fn sections_with_nothing_in_common_give_no_path() {
        assert_eq!(shared_path(&["A", "B"]), "");
        assert_eq!(shared_path(&[]), "");
    }

    #[test]
    fn a_heading_is_not_shared_just_because_its_text_starts_the_same() {
        assert_eq!(shared_path(&["Setup", "Setup notes"]), "");
    }

    /// (key, text) pairs make the items the grouping tests use.
    type Item = (&'static str, &'static str);

    fn items(list: &[Item]) -> Vec<Item> {
        list.to_vec()
    }

    fn grouped(list: &[Item], max: usize) -> Vec<Range<usize>> {
        group_joined(&items(list), max, |item| item.0, |item| item.1, 0, &Chars).expect("group")
    }

    #[test]
    fn a_parent_exactly_at_max_stays_whole() {
        let list = items(&[("a", "aa"), ("a", "bb")]);
        // "aa\n\nbb" is six characters.
        assert_eq!(grouped(&list, 6), vec![0..2]);
    }

    #[test]
    fn one_character_over_max_splits() {
        let list = items(&[("a", "aa"), ("a", "bb")]);
        assert_eq!(grouped(&list, 5), vec![0..1, 1..2]);
    }

    #[test]
    fn a_change_of_key_splits_even_when_small() {
        let list = items(&[("a", "aa"), ("a", "bb"), ("b", "cc")]);
        assert_eq!(grouped(&list, 100), vec![0..2, 2..3]);
    }

    #[test]
    fn an_item_over_max_is_a_parent_of_its_own() {
        let list = items(&[("a", "aa"), ("a", "cccccc"), ("a", "bb")]);
        assert_eq!(grouped(&list, 5), vec![0..1, 1..2, 2..3]);
    }

    #[test]
    fn overlap_left_out_counts_towards_the_parent_limit() {
        // "abcd" ends with "cd" and "cd ef" starts with it; with overlap 2 the joined text is
        // "abcd\n\n ef" (nine characters) instead of twelve.
        let list = items(&[("a", "abcd"), ("a", "cd ef")]);
        let with_overlap =
            |max| group_joined(&list, max, |item| item.0, |item| item.1, 2, &Chars).expect("group");
        assert_eq!(with_overlap(9), vec![0..2]);
        assert_eq!(with_overlap(8), vec![0..1, 1..2]);
    }

    #[test]
    fn no_items_give_no_parents() {
        assert!(
            group_joined(&[], 10, |item: &&str| item, |item: &&str| item, 0, &Chars)
                .expect("group")
                .is_empty()
        );
    }

    #[test]
    fn the_shared_overlap_is_written_once() {
        assert_eq!(
            join_text("alpha beta", "beta gamma", 4, &Chars).expect("join"),
            "alpha beta\n\n gamma"
        );
    }

    #[test]
    fn overlap_is_measured_in_the_chunk_unit() {
        // "cd" is two characters but one word: a word limit of 1 removes it, a character
        // limit of 1 would not.
        assert_eq!(
            join_text("ab cd", "cd ef", 1, &Words).expect("join"),
            "ab cd\n\n ef"
        );
        assert_eq!(
            join_text("ab cd", "cd ef", 1, &Chars).expect("join"),
            "ab cd\n\ncd ef"
        );
    }

    #[test]
    fn text_with_no_shared_part_is_joined_whole() {
        assert_eq!(
            join_text("one", "two", 10, &Chars).expect("join"),
            "one\n\ntwo"
        );
    }

    #[test]
    fn an_overlap_longer_than_allowed_is_not_removed() {
        assert_eq!(
            join_text("abcdef", "cdefgh", 2, &Chars).expect("join"),
            "abcdef\n\ncdefgh"
        );
    }

    #[test]
    fn a_next_text_fully_inside_prev_adds_nothing() {
        assert_eq!(
            join_text("xyz end", "end", 10, &Chars).expect("join"),
            "xyz end"
        );
    }
}
