//! Turns the page texts of a PDF into paragraphs. Headers, footers and page numbers that
//! repeat through the document are dropped, a word split by a hyphen at a line end is
//! joined, and the text is split on blank lines.

use std::collections::{HashMap, HashSet};

/// A paragraph and the page (1-based) it starts on.
pub type Paragraph = (usize, String);

/// Lines at the top and at the bottom of a page that may be a header or a footer.
const EDGE_LINES: usize = 3;

/// A header or footer must repeat on at least this many pages, and on at least half.
const MIN_PAGES: usize = 3;

/// The paragraphs of the document, in reading order. Empty when no text is left.
#[must_use]
pub fn clean(pages: &[String]) -> Vec<Paragraph> {
    let repeated = repeated_edges(pages);
    let mut out: Vec<Paragraph> = Vec::new();
    for (index, text) in pages.iter().enumerate() {
        // A paragraph never crosses a page, so each one cites exactly one page.
        let mut open = false;
        for line in kept_lines(text, &repeated) {
            let line = line.trim();
            if is_page_number(line) {
                continue;
            }
            if line.is_empty() {
                open = false;
                continue;
            }
            match out.last_mut() {
                Some((_, paragraph)) if open => join_line(paragraph, line),
                _ => out.push((index + 1, line.to_owned())),
            }
            open = true;
        }
    }
    out
}

/// Edge lines (the first and last few non-blank lines of a page) whose text repeats on at
/// least half of the pages, and on at least [`MIN_PAGES`] of them. Digits are compared as
/// `#`, so page numbers that change from page to page still repeat.
fn repeated_edges(pages: &[String]) -> HashSet<String> {
    if pages.len() < MIN_PAGES {
        return HashSet::new();
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    for text in pages {
        let keys: HashSet<String> = edge_lines(text).into_iter().map(|(_, key)| key).collect();
        for key in keys {
            *seen.entry(key).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|(_, count)| count * 2 >= pages.len())
        .map(|(key, _)| key)
        .collect()
}

/// The non-blank lines within [`EDGE_LINES`] of either end of a page, with their keys.
/// Returns the index of the line in the page's line list alongside the key.
fn edge_lines(text: &str) -> Vec<(usize, String)> {
    let numbered: Vec<(usize, &str)> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .collect();
    let count = numbered.len();
    numbered
        .into_iter()
        .enumerate()
        .filter(|(position, _)| *position < EDGE_LINES || position + EDGE_LINES >= count)
        .map(|(_, (index, line))| (index, key_of(line.trim())))
        .collect()
}

/// The lines of one page, without the header and footer lines that repeat.
fn kept_lines<'a>(text: &'a str, repeated: &HashSet<String>) -> Vec<&'a str> {
    let dropped: HashSet<usize> = edge_lines(text)
        .into_iter()
        .filter(|(_, key)| repeated.contains(key))
        .map(|(index, _)| index)
        .collect();
    text.lines()
        .enumerate()
        .filter(|(index, _)| !dropped.contains(index))
        .map(|(_, line)| line)
        .collect()
}

fn key_of(line: &str) -> String {
    line.chars()
        .map(|c| if c.is_ascii_digit() { '#' } else { c })
        .collect()
}

/// True for a line that holds a number and nothing but digits and separators: `12`, `- 3 -`.
fn is_page_number(line: &str) -> bool {
    line.chars().any(|c| c.is_ascii_digit())
        && line
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || "-–—.".contains(c))
}

/// Appends a line to a paragraph. A word split by a hyphen is joined to a lowercase line
/// that continues it; any other line is joined with a space.
fn join_line(paragraph: &mut String, line: &str) {
    let continues = line.chars().next().is_some_and(char::is_lowercase);
    if continues && ends_with_split_word(paragraph) {
        paragraph.pop();
    } else {
        paragraph.push(' ');
    }
    paragraph.push_str(line);
}

fn ends_with_split_word(text: &str) -> bool {
    let mut rev = text.chars().rev();
    rev.next() == Some('-') && rev.next().is_some_and(char::is_alphabetic)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_hyphen_at_a_line_end_joins_the_word() {
        let paragraphs = clean(&pages(&["impor-\ntant words here"]));
        assert_eq!(paragraphs, vec![(1, "important words here".to_owned())]);
    }

    #[test]
    fn a_hyphen_before_a_capital_is_kept() {
        let paragraphs = clean(&pages(&["Mid-\nWinter"]));
        assert_eq!(paragraphs, vec![(1, "Mid- Winter".to_owned())]);
    }

    #[test]
    fn a_header_repeated_on_every_page_is_dropped() {
        let texts = [
            "Annual Report\nbody one\n3",
            "Annual Report\nbody two\n4",
            "Annual Report\nbody three\n5",
        ];
        let paragraphs = clean(&pages(&texts));
        assert_eq!(
            paragraphs,
            vec![
                (1, "body one".to_owned()),
                (2, "body two".to_owned()),
                (3, "body three".to_owned())
            ]
        );
    }

    #[test]
    fn a_line_that_repeats_on_too_few_pages_is_kept() {
        let texts = ["Title\na", "b", "c"];
        let paragraphs = clean(&pages(&texts));
        assert!(paragraphs.iter().any(|(_, text)| text.contains("Title")));
    }

    #[test]
    fn blank_lines_separate_paragraphs_and_pages_are_numbered_from_one() {
        let paragraphs = clean(&pages(&["one\ntwo\n\nthree", "\nfour"]));
        assert_eq!(
            paragraphs,
            vec![
                (1, "one two".to_owned()),
                (1, "three".to_owned()),
                (2, "four".to_owned())
            ]
        );
    }
}
