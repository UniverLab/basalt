//! The reader that places spaces from glyph positions (`pdf-extract`), and the choice between
//! it and `lopdf`. A file the reader fails on, or reads as a different number of pages, keeps
//! the `lopdf` text. A panic inside the reader is caught here and never shown.

use std::panic::{catch_unwind, set_hook, take_hook, AssertUnwindSafe};

/// The text of each page, in order, read by `pdf-extract`. Its blank lines mark leading, not
/// paragraphs, so each run of newlines becomes one.
pub fn positioned_pages(bytes: &[u8]) -> Result<Vec<String>, String> {
    pdf_extract::extract_text_from_mem_by_pages(bytes)
        .map(|pages| pages.iter().map(|page| collapse_newlines(page)).collect())
        .map_err(|e| e.to_string())
}

/// `text` with every run of consecutive newlines replaced by a single one.
fn collapse_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut after_newline = false;
    for c in text.chars() {
        if c == '\n' && after_newline {
            continue;
        }
        after_newline = c == '\n';
        out.push(c);
    }
    out
}

/// The pages from `first` when it returns exactly `expected` of them. Otherwise `fallback`:
/// an error, a panic, or a different page count all keep the `lopdf` text.
pub fn choose_pages(
    bytes: &[u8],
    expected: usize,
    first: fn(&[u8]) -> Result<Vec<String>, String>,
    fallback: Vec<String>,
) -> Vec<String> {
    // The default hook would print the panic; it is caught below, so silence it meanwhile.
    let previous = take_hook();
    set_hook(Box::new(|_| {}));
    let result = catch_unwind(AssertUnwindSafe(|| first(bytes)));
    set_hook(previous);
    match result {
        Ok(Ok(pages)) if pages.len() == expected => pages,
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use std::panic::resume_unwind;

    use super::{choose_pages, collapse_newlines};

    #[test]
    fn runs_of_newlines_become_one() {
        assert_eq!(collapse_newlines("a\n\nb\n\n\nc"), "a\nb\nc");
        assert_eq!(collapse_newlines("a\nb"), "a\nb");
        assert_eq!(collapse_newlines("a  b\n\n"), "a  b\n");
    }

    fn fallback() -> Vec<String> {
        vec!["lopdf".to_owned()]
    }

    fn panics(_: &[u8]) -> Result<Vec<String>, String> {
        resume_unwind(Box::new("boom"))
    }

    fn errors(_: &[u8]) -> Result<Vec<String>, String> {
        Err("bad file".to_owned())
    }

    fn one_page(_: &[u8]) -> Result<Vec<String>, String> {
        Ok(vec!["one".to_owned()])
    }

    fn two_pages(_: &[u8]) -> Result<Vec<String>, String> {
        Ok(vec!["positioned".to_owned(), "two".to_owned()])
    }

    #[test]
    fn a_panic_in_the_reader_keeps_the_lopdf_text() {
        assert_eq!(choose_pages(&[], 2, panics, fallback()), fallback());
    }

    #[test]
    fn an_error_from_the_reader_keeps_the_lopdf_text() {
        assert_eq!(choose_pages(&[], 2, errors, fallback()), fallback());
    }

    #[test]
    fn a_different_page_count_keeps_the_lopdf_text() {
        assert_eq!(choose_pages(&[], 2, one_page, fallback()), fallback());
    }

    #[test]
    fn the_reader_is_used_when_it_returns_every_page() {
        assert_eq!(
            choose_pages(&[], 2, two_pages, fallback()),
            vec!["positioned".to_owned(), "two".to_owned()]
        );
    }
}
