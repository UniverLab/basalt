//! The context a passage carries into its embedded and word-indexed text: the document
//! title, then the heading path. It is taken from the document only; no model writes it.

use super::blocks::{parse_blocks, Kind};
use crate::contract::Content;

/// Longest title kept in a context, in characters.
pub const TITLE_CHARS: usize = 80;
/// Longest context, title included, in characters.
pub const CONTEXT_CHARS: usize = 200;

/// The title of a document: its first heading as the parser sees it (outside code blocks, and
/// Markdown only), or the file name when it has none.
#[must_use]
pub fn title(content: &str, markdown: bool, path: &str) -> String {
    parse_blocks(content, markdown)
        .ok()
        .and_then(|blocks| {
            blocks
                .into_iter()
                .find(|block| block.kind == Kind::Heading && !block.title.is_empty())
                .map(|block| block.title)
        })
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned())
}

/// The context line: the title cut to [`TITLE_CHARS`], then as many of the headings as fit in
/// [`CONTEXT_CHARS`], nearest kept. `headings` runs from the top of the document down, so the
/// farthest headings are dropped first.
#[must_use]
pub fn line(title: &str, headings: &[&str]) -> String {
    let title: String = title.chars().take(TITLE_CHARS).collect();
    let mut kept = headings;
    loop {
        let text = join(&title, kept);
        if text.chars().count() <= CONTEXT_CHARS || kept.is_empty() {
            return text;
        }
        kept = kept.get(1..).unwrap_or_default();
    }
}

fn join(title: &str, headings: &[&str]) -> String {
    std::iter::once(title)
        .chain(headings.iter().copied())
        .collect::<Vec<_>>()
        .join(" > ")
}

/// The title of a parsed file: the first heading of Markdown or text, or the file name, which
/// is also the title of a PDF.
#[must_use]
pub fn title_of(content: &Content, path: &str) -> String {
    match content {
        Content::Text { text, markdown, .. } => title(text, *markdown, path),
        Content::Pages(_) => title("", false, path),
    }
}

/// The headings of a passage's heading path, from the top down. The title is dropped when it
/// is the first heading, so it is not written twice.
#[must_use]
pub fn headings<'a>(path: &'a str, title: &str) -> Vec<&'a str> {
    let mut headings: Vec<&str> = path
        .split(" > ")
        .filter(|heading| !heading.is_empty())
        .collect();
    if headings.first() == Some(&title) {
        headings.remove(0);
    }
    headings
}

#[cfg(test)]
mod tests {
    use super::{line, title, CONTEXT_CHARS, TITLE_CHARS};

    #[test]
    fn the_first_heading_is_the_title() {
        assert_eq!(title("intro\n# Guide\n## Part", true, "docs/a.md"), "Guide");
    }

    #[test]
    fn without_a_heading_the_file_name_is_the_title() {
        assert_eq!(title("plain text", true, "notes/day.txt"), "day.txt");
    }

    #[test]
    fn a_hash_tag_is_not_a_heading() {
        assert_eq!(title("#tag line\nbody", true, "a/b.md"), "b.md");
    }

    #[test]
    fn a_hash_line_inside_a_code_block_is_not_a_title() {
        let text = "```\n# not a title\n```\n## Real\n";
        assert_eq!(title(text, true, "a/b.md"), "Real");
    }

    #[test]
    fn plain_text_has_no_title_from_hash_lines() {
        assert_eq!(title("# looks like one", false, "a/b.txt"), "b.txt");
    }

    #[test]
    fn a_heading_with_no_title_text_is_skipped() {
        assert_eq!(title("#\n## Named\n", true, "a/b.md"), "Named");
    }

    #[test]
    fn a_title_of_exactly_eighty_characters_stays_whole() {
        let exact = "t".repeat(TITLE_CHARS);
        assert_eq!(line(&exact, &[]), exact);
    }

    #[test]
    fn a_longer_title_is_cut_to_eighty() {
        let long = "t".repeat(TITLE_CHARS + 1);
        assert_eq!(line(&long, &[]).chars().count(), TITLE_CHARS);
    }

    #[test]
    fn the_title_alone_is_the_whole_context() {
        assert_eq!(line("Guide", &[]), "Guide");
    }

    #[test]
    fn headings_are_joined_nearest_last() {
        assert_eq!(
            line("Guide", &["Setup", "Install"]),
            "Guide > Setup > Install"
        );
    }

    #[test]
    fn the_farthest_headings_are_dropped_first() {
        let far = "f".repeat(100);
        let near = "n".repeat(90);
        let text = line("Guide", &[&far, &near]);
        assert_eq!(text, format!("Guide > {near}"));
        assert!(text.chars().count() <= CONTEXT_CHARS);
    }

    #[test]
    fn a_context_of_exactly_two_hundred_characters_is_kept() {
        let heading = "h".repeat(CONTEXT_CHARS - "Guide > ".len());
        let text = line("Guide", &[&heading]);
        assert_eq!(text.chars().count(), CONTEXT_CHARS);
    }

    #[test]
    fn one_character_over_two_hundred_drops_the_heading() {
        let heading = "h".repeat(CONTEXT_CHARS - "Guide > ".len() + 1);
        assert_eq!(line("Guide", &[&heading]), "Guide");
    }
}
