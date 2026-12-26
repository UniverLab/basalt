//! The passages and parents a sync makes from the changed files: the context of each passage,
//! its hash, and the parents of each file. Pure apart from the token counts of the model.

use super::SentenceVectors;
use crate::chunk::{context, parent, Passage};
use crate::contract::{Chunker, Content, Cut, Entry, FileRecord, Measure, Strategy};
use crate::error::Result;
use crate::index;

/// Tokens the embedding model reads of one passage with its context; the context is shortened
/// to fit this.
const MODEL_TOKENS: usize = crate::embed::onnx::MAX_TOKENS;

/// The passages and parents a sync makes from the changed files.
#[derive(Debug, Default)]
pub(crate) struct Chunked {
    /// Each passage with the hash of its embedded text.
    pub(crate) passages: Vec<(Entry, String)>,
    /// Each parent with the indexes, into `passages`, of the passages it holds.
    pub(crate) parents: Vec<(Entry, Vec<usize>)>,
}

/// Splits every changed file into passages, each with the hash of its embedded text, and,
/// when `cut` keeps parents, groups the passages of each file into parents. `sentence_vectors`
/// holds the vectors `semantic` cuts a file with, by its path; other strategies ignore them.
pub(crate) fn chunk_changed(
    changed: &[(FileRecord, Option<Content>)],
    chunker: &dyn Chunker,
    cut: &Cut,
    sentence_vectors: &SentenceVectors,
) -> Result<Chunked> {
    let mut chunked = Chunked::default();
    for (record, content) in changed {
        let Some(content) = content else { continue };
        let file_cut = Cut {
            limits: cut.limits,
            strategy: cut.strategy,
            threshold: cut.threshold,
            measure: cut.measure,
            sentence_vectors: sentence_vectors.get(&record.path).map(Vec::as_slice),
            parent_max: cut.parent_max,
            context: cut.context,
            model: cut.model,
        };
        let title = if cut.context {
            context::title_of(content, &record.path)
        } else {
            String::new()
        };
        let mut entries = Vec::new();
        for part in chunker.chunk(content, &file_cut)? {
            let context = if cut.context {
                fitted_context(&title, &part, cut.model)?
            } else {
                String::new()
            };
            entries.push(Entry {
                file: record.path.clone(),
                passage: part,
                context,
            });
        }
        let base = chunked.passages.len();
        if let Some(max) = cut.parent_max {
            chunked
                .parents
                .extend(make_parents(&entries, max, cut, base)?);
        }
        for entry in entries {
            let hash = index::sha256_hex(entry.embedded_text().as_bytes());
            chunked.passages.push((entry, hash));
        }
    }
    Ok(chunked)
}

/// The context of one passage: the title and the heading path, as they fit the model's token
/// limit with the passage. Headings go first, nearest kept, and then the title; the passage is
/// never shortened. Without a model, the context is written whole.
fn fitted_context(title: &str, part: &Passage, model: Option<&dyn Measure>) -> Result<String> {
    let headings = context::headings(&part.heading_path, title);
    for skip in 0..=headings.len() {
        let line = context::line(title, headings.get(skip..).unwrap_or_default());
        let Some(model) = model else { return Ok(line) };
        let with_passage = format!("{line}\n{}", part.text);
        if model.size(&with_passage)? <= MODEL_TOKENS {
            return Ok(line);
        }
    }
    Ok(String::new())
}

/// The parents of one file's passages, `base` being the index of its first passage in the sync.
fn make_parents(
    entries: &[Entry],
    max: usize,
    cut: &Cut,
    base: usize,
) -> Result<Vec<(Entry, Vec<usize>)>> {
    let items: Vec<(String, &str)> = entries
        .iter()
        .map(|entry| {
            (
                run_key(&entry.passage, cut.strategy),
                entry.passage.text.as_str(),
            )
        })
        .collect();
    let groups = parent::group_joined(
        &items,
        max,
        |item| item.0.as_str(),
        |item| item.1,
        cut.limits.overlap_chars,
        cut.measure,
    )?;
    let mut parents = Vec::new();
    for range in groups {
        let Some(members) = entries.get(range.clone()) else {
            continue;
        };
        let Some(parent) = join_parent(members, cut.limits.overlap_chars, cut.measure)? else {
            continue;
        };
        parents.push((parent, range.map(|index| base + index).collect()));
    }
    Ok(parents)
}

/// What a parent may not cross: the page of a PDF passage, else its section. `fixed` has no
/// sections, so the whole file is one run there, split only by the parent limit.
fn run_key(passage: &Passage, strategy: Strategy) -> String {
    match passage.page_start {
        Some(page) => format!("page {page}"),
        None if strategy == Strategy::Fixed => String::new(),
        None => passage.heading_path.clone(),
    }
}

/// The parent made of consecutive passages of one section: its text is the passages' texts
/// joined with the repeated overlap left out, and its lines or pages run from the first
/// passage to the last. `None` for no passages.
fn join_parent(members: &[Entry], overlap: usize, measure: &dyn Measure) -> Result<Option<Entry>> {
    let Some((first, rest)) = members.split_first() else {
        return Ok(None);
    };
    let Some(last) = members.last() else {
        return Ok(None);
    };
    let mut text = first.passage.text.clone();
    for next in rest {
        text = parent::join_text(&text, &next.passage.text, overlap, measure)?;
    }
    let paths: Vec<&str> = members
        .iter()
        .map(|member| member.passage.heading_path.as_str())
        .collect();
    Ok(Some(Entry {
        file: first.file.clone(),
        passage: Passage {
            heading_path: parent::shared_path(&paths),
            start_line: first.passage.start_line,
            end_line: last.passage.end_line,
            page_start: first.passage.page_start,
            page_end: last.passage.page_end,
            text,
        },
        context: String::new(),
    }))
}

#[cfg(test)]
mod fit_tests {
    use super::{fitted_context, run_key, Measure, Passage, Result, Strategy};

    /// Counts characters, so the model limit is easy to reason about in tests.
    struct Chars;

    impl Measure for Chars {
        fn size(&self, text: &str) -> Result<usize> {
            Ok(text.chars().count())
        }
    }

    fn part(path: &str, text: &str) -> Passage {
        Passage {
            heading_path: path.to_owned(),
            start_line: 1,
            end_line: 1,
            page_start: None,
            page_end: None,
            text: text.to_owned(),
        }
    }

    #[test]
    fn without_a_model_the_whole_context_is_written() {
        let context = fitted_context("Guide", &part("Guide > Setup", "body"), None).expect("fit");
        assert_eq!(context, "Guide > Setup");
    }

    #[test]
    fn headings_are_dropped_farthest_first_until_the_passage_fits() {
        // With a 500 character passage and a limit of 512, "Guide > Setup > Install" (23) and
        // "Guide > Setup" (13) both overflow with the newline; only the title fits.
        let body = "x".repeat(500);
        let passage = part("Guide > Setup > Install", &body);
        let context = fitted_context("Guide", &passage, Some(&Chars)).expect("fit");
        assert_eq!(context, "Guide");
    }

    #[test]
    fn fixed_keeps_every_section_in_one_run() {
        let first = run_key(&part("A > B", "x"), Strategy::Fixed);
        let second = run_key(&part("C", "y"), Strategy::Fixed);
        assert_eq!(first, second);
    }

    #[test]
    fn markdown_runs_split_by_section() {
        let first = run_key(&part("A", "x"), Strategy::Markdown);
        let second = run_key(&part("B", "y"), Strategy::Markdown);
        assert_ne!(first, second);
    }

    #[test]
    fn a_pdf_page_is_its_own_run_even_under_fixed() {
        let mut first = part("", "x");
        first.page_start = Some(2);
        let mut second = first.clone();
        second.page_start = Some(3);
        assert_ne!(
            run_key(&first, Strategy::Fixed),
            run_key(&second, Strategy::Fixed)
        );
    }

    #[test]
    fn a_passage_that_cannot_fit_with_any_context_loses_all_of_it() {
        let body = "x".repeat(super::MODEL_TOKENS);
        let context =
            fitted_context("Guide", &part("Guide > Setup", &body), Some(&Chars)).expect("fit");
        assert_eq!(context, "");
    }
}
