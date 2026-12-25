//! Splits Markdown and plain text into passages.
//!
//! Blocks (headings, paragraphs, fenced code, tables) are the units that are
//! packed into passages. A passage never spans two sections, a fenced code block
//! or table is never cut unless it alone is over the limit, and the next passage
//! opens with the trailing paragraphs of the previous one. The decision on where
//! passages start and end is taken by [`crate::plan`]. Sizes are counted by the
//! [`Measure`] of the [`Cut`]: characters, or tokens of the embedding model.

use crate::config;
use crate::contract::{Chunker, Content, Cut, Measure, Strategy};
use crate::error::{Error, Result};
use crate::plan::{plan, Limits, PlanError, Span};

mod fixed;
#[cfg(kani)]
mod fixed_proofs;
mod pages;
mod semantic;

pub use pages::chunk_pages;
pub use semantic::sentence_texts;

/// One passage of a document, with where it sits in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Heading titles from the top of the document down to this section, joined with " > ".
    pub heading_path: String,
    /// First line of the passage, 1-based.
    pub start_line: usize,
    /// Last line of the passage, 1-based and inclusive. Zero for a PDF passage.
    pub end_line: usize,
    /// First and last page of a PDF passage, 1-based and inclusive; `None` for Markdown and text.
    pub page_start: Option<usize>,
    pub page_end: Option<usize>,
    pub text: String,
}

/// Counts characters: the unit of `[chunk] unit = "chars"`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Chars;

impl Measure for Chars {
    fn size(&self, text: &str) -> Result<usize> {
        Ok(text.chars().count())
    }
}

/// Builds the [`Cut`] that `[chunk]` describes, measuring with `measure`.
pub fn cut_for<'a>(chunk: &config::Chunk, measure: &'a dyn Measure) -> Result<Cut<'a>> {
    let strategy: Strategy = chunk.strategy.parse().map_err(Error::Internal)?;
    Ok(Cut {
        limits: Limits {
            max_chars: chunk.max_passage_chars,
            overlap_chars: chunk.overlap_chars,
        },
        strategy,
        threshold: chunk
            .semantic_threshold
            .unwrap_or(config::SEMANTIC_THRESHOLD),
        measure,
        sentence_vectors: None,
    })
}

/// The first [`Chunker`]: Markdown by heading and block, plain text by paragraph, and PDFs by
/// page-aware paragraph.
#[derive(Debug, Clone, Copy, Default)]
pub struct Splitter;

impl Chunker for Splitter {
    fn chunk(&self, content: &Content, cut: &Cut) -> Result<Vec<Passage>> {
        match content {
            Content::Text { markdown, text } => chunk_document(text, *markdown, cut),
            // PDFs are cut by page-aware paragraph whatever the strategy.
            Content::Pages(paragraphs) => chunk_pages(paragraphs, cut),
        }
    }
}

/// Splits Markdown into passages by heading, then by paragraph.
pub fn chunk_markdown(content: &str, cut: &Cut) -> Result<Vec<Passage>> {
    chunk_document(content, true, cut)
}

/// Splits plain text into passages by paragraph (blank lines separate paragraphs).
pub fn chunk_text(content: &str, cut: &Cut) -> Result<Vec<Passage>> {
    chunk_document(content, false, cut)
}

/// Cuts a Markdown or plain text document with the strategy of `cut`.
pub fn chunk_document(text: &str, markdown: bool, cut: &Cut) -> Result<Vec<Passage>> {
    match cut.strategy {
        Strategy::Fixed => fixed::chunk(text, markdown, cut),
        Strategy::Semantic => semantic::chunk(text, markdown, cut),
        Strategy::Markdown | Strategy::Recursive => {
            chunk_sections(sections(parse_blocks(text, markdown)?), cut)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Heading,
    Paragraph,
    Fence,
    Table,
    /// A run of sentences cut by `semantic`: a cut opens it, so it never repeats as overlap.
    Run,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    kind: Kind,
    /// Heading level (1 to 6); 0 for other blocks.
    level: usize,
    /// Heading title; empty for other blocks.
    title: String,
    /// 1-based first and last line, inclusive.
    start: usize,
    end: usize,
    text: String,
    /// Size of `text` in the unit of the cut; set before the block is packed.
    size: usize,
}

impl Block {
    fn from_lines(kind: Kind, first: usize, lines: &[&str]) -> Result<Self> {
        let (level, title) = match kind {
            Kind::Heading => lines
                .first()
                .and_then(|line| heading(line.trim_start()))
                .ok_or_else(|| Error::Internal("a heading block without a heading".to_owned()))?,
            _ => (0, String::new()),
        };
        Ok(Self {
            kind,
            level,
            title,
            start: first + 1,
            end: first + lines.len(),
            text: lines.join("\n"),
            size: 0,
        })
    }

    fn single(kind: Kind, line: usize, text: &str) -> Self {
        Self {
            kind,
            level: 0,
            title: String::new(),
            start: line,
            end: line,
            text: text.to_owned(),
            size: 0,
        }
    }

    fn repeatable(&self) -> bool {
        matches!(self.kind, Kind::Paragraph | Kind::Heading)
    }
}

struct Section {
    path: String,
    blocks: Vec<Block>,
}

fn parse_blocks(content: &str, markdown: bool) -> Result<Vec<Block>> {
    let lines: Vec<&str> = content.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while let Some(line) = lines.get(i) {
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let (kind, end) = take_block(&lines, i, markdown);
        let block_lines = lines
            .get(i..end)
            .ok_or_else(|| Error::Internal("a block runs past the end of the text".to_owned()))?;
        blocks.push(Block::from_lines(kind, i, block_lines)?);
        i = end;
    }
    Ok(blocks)
}

/// Returns the kind of the block starting at `i` and the index just past its last line.
/// `i` is a valid line index: the caller has just read it.
fn take_block(lines: &[&str], i: usize, markdown: bool) -> (Kind, usize) {
    let trimmed = lines.get(i).map_or("", |line| line.trim_start());
    if markdown {
        if heading(trimmed).is_some() {
            return (Kind::Heading, i + 1);
        }
        if let Some(fence) = fence_open(trimmed) {
            return (Kind::Fence, fence_end(lines, i, fence));
        }
        if trimmed.starts_with('|') {
            let end = run_end(lines, i, |l| l.trim_start().starts_with('|'));
            return (Kind::Table, end);
        }
        let end = run_end(lines, i, |l| {
            !l.trim().is_empty() && !starts_special_block(l.trim_start())
        });
        return (Kind::Paragraph, end);
    }
    (Kind::Paragraph, run_end(lines, i, |l| !l.trim().is_empty()))
}

fn starts_special_block(trimmed: &str) -> bool {
    heading(trimmed).is_some() || fence_open(trimmed).is_some() || trimmed.starts_with('|')
}

/// Index just past the last consecutive line from `i` (which satisfies `keep`) that satisfies `keep`.
fn run_end(lines: &[&str], i: usize, keep: impl Fn(&str) -> bool) -> usize {
    let mut end = i + 1;
    while lines.get(end).is_some_and(|line| keep(line)) {
        end += 1;
    }
    end
}

fn fence_end(lines: &[&str], open: usize, (marker, len): (char, usize)) -> usize {
    (open + 1..lines.len())
        .find(|&j| {
            lines
                .get(j)
                .is_some_and(|line| is_fence_close(line.trim_start(), marker, len))
        })
        .map_or(lines.len(), |j| j + 1)
}

fn heading(trimmed: &str) -> Option<(usize, String)> {
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    let rest = trimmed.get(level..)?;
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim_end();
    Some((level, title.to_owned()))
}

fn fence_open(trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.chars().take_while(|c| *c == marker).count();
    (len >= 3).then_some((marker, len))
}

fn is_fence_close(trimmed: &str, marker: char, len: usize) -> bool {
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    run >= len
        && trimmed
            .get(run * marker.len_utf8()..)
            .is_some_and(|rest| rest.trim().is_empty())
}

fn sections(blocks: Vec<Block>) -> Vec<Section> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut done = Vec::new();
    let mut current = Section {
        path: String::new(),
        blocks: Vec::new(),
    };
    for block in blocks {
        if block.kind == Kind::Heading {
            stack.truncate(block.level.saturating_sub(1));
            stack.push((block.level, block.title.clone()));
            let next = Section {
                path: heading_path(&stack),
                blocks: Vec::new(),
            };
            done.push(std::mem::replace(&mut current, next));
        }
        current.blocks.push(block);
    }
    done.push(current);
    done.retain(|section| !section.blocks.is_empty());
    done
}

fn heading_path(stack: &[(usize, String)]) -> String {
    stack
        .iter()
        .map(|(_, title)| title.as_str())
        .filter(|title| !title.is_empty())
        .collect::<Vec<_>>()
        .join(" > ")
}

fn chunk_sections(sections: Vec<Section>, cut: &Cut) -> Result<Vec<Passage>> {
    let mut passages = Vec::new();
    for section in sections {
        passages.extend(pack(section.blocks, &section.path, cut)?);
    }
    Ok(passages)
}

/// Groups the blocks of one section into passages no longer than the limit. A block over
/// the limit is cut on its own and ends the run of blocks before it.
fn pack(blocks: Vec<Block>, path: &str, cut: &Cut) -> Result<Vec<Passage>> {
    let max = cut.limits.max_chars;
    let mut passages = Vec::new();
    let mut run: Vec<Block> = Vec::new();
    for mut block in blocks {
        block.size = cut.measure.size(&block.text)?;
        if block.size > max {
            flush_run(&mut run, path, cut, &mut passages)?;
            for piece in cut_block(&block, cut)? {
                passages.push(passage(std::slice::from_ref(&piece), path)?);
            }
        } else {
            run.push(block);
        }
    }
    flush_run(&mut run, path, cut, &mut passages)?;
    Ok(passages)
}

/// Asks [`plan`] where the passages of a run of blocks start and end, and builds them.
fn flush_run(
    run: &mut Vec<Block>,
    path: &str,
    cut: &Cut,
    passages: &mut Vec<Passage>,
) -> Result<()> {
    let lens: Vec<usize> = run.iter().map(|block| block.size).collect();
    let repeatable: Vec<bool> = run.iter().map(Block::repeatable).collect();
    let mut spans = vec![Span::default(); run.len()];
    let count = plan(&lens, &repeatable, cut.limits, &mut spans).map_err(plan_failure)?;
    for span in spans.iter().take(count) {
        let group = run
            .get(span.repeat_start..span.end)
            .ok_or_else(|| Error::Internal("a passage span lies outside its run".to_owned()))?;
        let joined = passage(group, path)?;
        // The plan counts a flat separator between blocks; a token count is not additive,
        // so the joined text is measured again. When it is over the limit the blocks are
        // emitted one by one: each fits on its own, so no passage exceeds the limit.
        if group.len() > 1 && cut.measure.size(&joined.text)? > cut.limits.max_chars {
            for block in group {
                passages.push(passage(std::slice::from_ref(block), path)?);
            }
        } else {
            passages.push(joined);
        }
    }
    run.clear();
    Ok(())
}

/// The decision only fails on a bug in Basalt: the splitter always hands it matching lists.
fn plan_failure(err: PlanError) -> Error {
    Error::Internal(format!("the passage plan failed: {err:?}"))
}

fn passage(group: &[Block], path: &str) -> Result<Passage> {
    let (Some(first), Some(last)) = (group.first(), group.last()) else {
        return Err(Error::Internal("a passage without blocks".to_owned()));
    };
    Ok(Passage {
        heading_path: path.to_owned(),
        start_line: first.start,
        end_line: last.end,
        page_start: None,
        page_end: None,
        text: group
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
    })
}

/// Cuts one block that is over the limit: by line and then by unit for `markdown`, and by
/// the finer units of [`recursive_pieces`] for `recursive`.
fn cut_block(block: &Block, cut: &Cut) -> Result<Vec<Block>> {
    match cut.strategy {
        Strategy::Markdown => cut_lines(block, cut),
        Strategy::Recursive | Strategy::Fixed | Strategy::Semantic => cut_recursive(block, cut),
    }
}

/// Splits one block that is over the limit into pieces, by line, then by unit.
fn cut_lines(block: &Block, cut: &Cut) -> Result<Vec<Block>> {
    let max = cut.limits.max_chars;
    let mut pieces = Vec::new();
    let mut piece: Option<Block> = None;
    for (offset, line) in block.text.lines().enumerate() {
        let line_no = block.start + offset;
        for part in split_fit(line, cut)? {
            if let Some(open) = piece.as_mut() {
                let joined = format!("{}\n{part}", open.text);
                if cut.measure.size(&joined)? <= max {
                    open.text = joined;
                    open.end = line_no;
                    continue;
                }
            }
            if let Some(done) = piece.replace(Block::single(block.kind, line_no, &part)) {
                pieces.push(done);
            }
        }
    }
    pieces.extend(piece);
    Ok(pieces)
}

/// Splits `text` into pieces no longer than the limit, each the longest prefix that fits and
/// at least one character long. Concatenating the pieces gives back `text`.
pub(crate) fn split_fit(text: &str, cut: &Cut) -> Result<Vec<String>> {
    if cut.limits.max_chars == 0 {
        return Err(Error::Internal(
            "a passage limit of zero cannot hold any text".to_owned(),
        ));
    }
    if text.is_empty() {
        return Ok(vec![String::new()]);
    }
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let end = longest_prefix(rest, cut)?;
        let (head, tail) = rest.split_at(end);
        pieces.push(head.to_owned());
        rest = tail;
    }
    Ok(pieces)
}

/// Byte length of the longest prefix of `text` that measures within the limit (at least one
/// character). Found by binary search, so it takes a logarithmic number of measurements.
fn longest_prefix(text: &str, cut: &Cut) -> Result<usize> {
    let ends: Vec<usize> = text
        .char_indices()
        .skip(1)
        .map(|(index, _)| index)
        .chain(std::iter::once(text.len()))
        .collect();
    let fits = |end: usize| -> Result<bool> {
        Ok(cut.measure.size(text.get(..end).unwrap_or(text))? <= cut.limits.max_chars)
    };
    let mut lo = 0;
    let mut hi = ends.len();
    // Answer: the number of characters, `lo + 1`, with `lo` in `0..ends.len()`.
    if !fits(ends.first().copied().unwrap_or(text.len()))? {
        return Ok(text.chars().next().map_or(0, char::len_utf8));
    }
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if fits(ends.get(mid).copied().unwrap_or(text.len()))? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(ends.get(lo).copied().unwrap_or(text.len()))
}

/// Cuts a block by the finer units: paragraphs, sentences, words, then characters. Each piece
/// keeps the line where it starts.
fn cut_recursive(block: &Block, cut: &Cut) -> Result<Vec<Block>> {
    let mut found = Vec::new();
    fit_text(&block.text, 0, cut, 0, &mut found)?;
    Ok(found
        .into_iter()
        .map(|(offset, text)| {
            let start = block.start + block.text.get(..offset).unwrap_or("").matches('\n').count();
            let end = start + text.matches('\n').count();
            Block {
                kind: block.kind,
                level: 0,
                title: String::new(),
                start,
                end,
                text,
                size: 0,
            }
        })
        .collect())
}

/// Appends the pieces of `text` (which starts at byte `base` of the block) that fit, each
/// trimmed, with the byte offset where it starts. `level` is 0 for paragraphs, 1 for
/// sentences, 2 for words and 3 for characters.
fn fit_text(
    text: &str,
    base: usize,
    cut: &Cut,
    level: usize,
    out: &mut Vec<(usize, String)>,
) -> Result<()> {
    if cut.measure.size(text)? <= cut.limits.max_chars {
        push_trimmed(out, base, text);
        return Ok(());
    }
    if level >= 3 {
        let mut offset = base;
        for piece in split_fit(text, cut)? {
            push_trimmed(out, offset, &piece);
            offset += piece.len();
        }
        return Ok(());
    }
    fit_level(text, base, cut, level, out)
}

/// Packs the units of one level into pieces that fit. A unit over the limit is handed to the
/// next finer level.
fn fit_level(
    text: &str,
    base: usize,
    cut: &Cut,
    level: usize,
    out: &mut Vec<(usize, String)>,
) -> Result<()> {
    let max = cut.limits.max_chars;
    let bounds = boundaries(text, level);
    // Start of the group being packed, and its end.
    let mut group: Option<(usize, usize)> = None;
    for pair in bounds.windows(2) {
        let (Some(&start), Some(&end)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let unit = text.get(start..end).unwrap_or("");
        if cut.measure.size(unit)? > max {
            if let Some((g_start, g_end)) = group.take() {
                push_trimmed(out, base + g_start, text.get(g_start..g_end).unwrap_or(""));
            }
            fit_text(unit, base + start, cut, level + 1, out)?;
            continue;
        }
        group = Some(match group {
            Some((g_start, _))
                if cut.measure.size(text.get(g_start..end).unwrap_or(""))? <= max =>
            {
                (g_start, end)
            }
            Some((g_start, g_end)) => {
                push_trimmed(out, base + g_start, text.get(g_start..g_end).unwrap_or(""));
                (start, end)
            }
            None => (start, end),
        });
    }
    if let Some((g_start, g_end)) = group {
        push_trimmed(out, base + g_start, text.get(g_start..g_end).unwrap_or(""));
    }
    Ok(())
}

/// Byte positions where a unit of `level` starts, from 0 to the end of the text.
fn boundaries(text: &str, level: usize) -> Vec<usize> {
    let mut out = vec![0];
    for (index, c) in text.char_indices().skip(1) {
        let before = text.get(..index).unwrap_or("");
        let after = text.get(index..).unwrap_or("");
        let cut_here = match level {
            0 => before.ends_with("\n\n") && !after.starts_with('\n'),
            1 => {
                let ends_sentence = before
                    .chars()
                    .next_back()
                    .is_some_and(|last| matches!(last, '.' | '!' | '?' | '…'));
                let list_or_row = before.ends_with('\n')
                    && (after.starts_with('|')
                        || after.starts_with("- ")
                        || after.starts_with("* "));
                (ends_sentence && c.is_whitespace()) || list_or_row
            }
            _ => {
                let prev_space = before.chars().next_back().is_some_and(char::is_whitespace);
                prev_space && !c.is_whitespace()
            }
        };
        if cut_here {
            out.push(index);
        }
    }
    out.push(text.len());
    out
}

/// Pushes `text` trimmed of surrounding white space, at byte `offset`, unless nothing is left.
fn push_trimmed(out: &mut Vec<(usize, String)>, offset: usize, text: &str) {
    let lead = text.len() - text.trim_start().len();
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        out.push((offset + lead, trimmed.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    static CHARS: Chars = Chars;

    fn config(max: usize, overlap: usize) -> Cut<'static> {
        Cut {
            limits: Limits {
                max_chars: max,
                overlap_chars: overlap,
            },
            strategy: Strategy::Markdown,
            threshold: config::SEMANTIC_THRESHOLD,
            measure: &CHARS,
            sentence_vectors: None,
        }
    }

    #[test]
    fn hash_inside_a_fence_is_not_a_heading() {
        let content = "# Real\n\n```\n# not a heading\n```\n\nAfter the code.\n";
        let passages = chunk_markdown(content, &config(1600, 200)).expect("chunks");
        assert!(passages.iter().all(|p| p.heading_path == "Real"));
        assert!(passages.iter().any(|p| p.text.contains("# not a heading")));
    }

    #[test]
    fn table_is_not_cut_when_it_fits() {
        let table = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |";
        let content = format!("Intro paragraph text here.\n\n{table}\n\nAfter.\n");
        let passages = chunk_markdown(&content, &config(50, 10)).expect("chunks");
        let holder = passages
            .iter()
            .find(|p| p.text.contains("| 1 | 2 |"))
            .expect("a passage holds the table");
        assert!(holder.text.contains("| a | b |"));
        assert!(holder.text.contains("| 3 | 4 |"));
    }

    #[test]
    fn passages_never_span_sections() {
        let content = "# A\n\nfirst body\n\n# B\n\nsecond body\n";
        let passages = chunk_markdown(content, &config(1600, 200)).expect("chunks");
        let second = passages
            .iter()
            .find(|p| p.text.contains("second body"))
            .expect("second body is stored");
        assert_eq!(second.heading_path, "B");
        assert!(!second.text.contains("first body"));
        assert_eq!(second.start_line, 5);
    }

    #[test]
    fn long_section_is_split_by_paragraph_with_overlap() {
        let body = (1..=6)
            .map(|n| format!("Paragraph number {n} has some words."))
            .collect::<Vec<_>>()
            .join("\n\n");
        let passages = chunk_text(&body, &config(90, 40)).expect("chunks");
        assert!(passages.len() > 1);
        assert!(passages.iter().all(|p| p.text.chars().count() <= 90));
        assert!(passages[1].text.starts_with("Paragraph number 2"));
    }

    #[test]
    fn overlong_line_is_cut_by_characters() {
        let line = "x".repeat(250);
        let passages = chunk_text(&line, &config(100, 10)).expect("chunks");
        assert_eq!(passages.len(), 3);
        assert_eq!(passages[0].start_line, 1);
        assert_eq!(passages[2].end_line, 1);
    }

    fn small(content: &str) -> Vec<Passage> {
        chunk_markdown(content, &config(40, 0)).expect("chunks")
    }

    fn small_text(content: &str) -> Vec<Passage> {
        chunk_text(content, &config(40, 0)).expect("chunks")
    }

    #[test]
    fn paragraph_ends_before_a_heading_on_the_next_line() {
        let passages = small("Intro paragraph line one.\n# Title\nBody under it.");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].text, "Intro paragraph line one.");
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 1));
        assert_eq!(passages[1].heading_path, "Title");
        assert_eq!(passages[1].start_line, 2);
    }

    #[test]
    fn paragraph_ends_before_a_fence_on_the_next_line() {
        let passages = small("Paragraph before the fence.\n```\nlet total = sum(values);\n```");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].text, "Paragraph before the fence.");
        assert_eq!((passages[1].start_line, passages[1].end_line), (2, 4));
        assert_eq!(passages[1].text, "```\nlet total = sum(values);\n```");
    }

    #[test]
    fn paragraph_ends_before_a_table_on_the_next_line() {
        let passages = small("Paragraph before the table.\n| a | b |\n|---|---|\n| 1 | 2 |");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].text, "Paragraph before the table.");
        assert_eq!((passages[1].start_line, passages[1].end_line), (2, 4));
        assert_eq!(passages[1].text, "| a | b |\n|---|---|\n| 1 | 2 |");
    }

    #[test]
    fn plain_lines_form_one_paragraph_until_a_blank_line() {
        let passages =
            small("Alpha line one.\nBeta line two.\nGamma.\n \t\n\nSecond paragraph is here.");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].text, "Alpha line one.\nBeta line two.\nGamma.");
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 3));
        assert_eq!(passages[1].text, "Second paragraph is here.");
        assert_eq!((passages[1].start_line, passages[1].end_line), (6, 6));
    }

    #[test]
    fn heading_levels_one_to_six_open_a_section() {
        for level in 1..=6 {
            let content = format!("{} Level {level}\n\nBody text.", "#".repeat(level));
            let passages = small(&content);
            assert_eq!(passages.len(), 1);
            assert_eq!(passages[0].heading_path, format!("Level {level}"));
        }
    }

    #[test]
    fn seven_hashes_and_hash_words_are_paragraph_text() {
        let passages = small("####### Seven\n\n#word line");
        assert_eq!(passages.len(), 1);
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[0].text, "####### Seven\n\n#word line");
    }

    #[test]
    fn a_line_of_only_hashes_is_a_heading_with_an_empty_title() {
        let passages = small("# Top\n\nTop body text.\n#\nEmpty body text.");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].heading_path, "Top");
        assert_eq!(passages[1].heading_path, "");
        assert_eq!(passages[1].start_line, 4);
        assert_eq!(passages[1].text, "#\n\nEmpty body text.");
    }

    #[test]
    fn closing_hashes_and_a_tab_after_the_marker_are_handled() {
        let passages = small("## Setup ##\n\nBody.\n\n#\tTabbed\n\nMore.");
        let paths: Vec<&str> = passages.iter().map(|p| p.heading_path.as_str()).collect();
        assert_eq!(paths, ["Setup", "Tabbed"]);
    }

    #[test]
    fn tilde_fence_with_info_text_opens_and_closes() {
        let passages = small("~~~ rust\n# not heading\n~~~\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 3));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 5);
    }

    #[test]
    fn two_markers_do_not_open_a_fence() {
        let passages = small("``\n# Real heading\n\n~~\n# Second heading");
        assert!(passages
            .iter()
            .any(|p| p.heading_path == "Real heading" && p.start_line == 2));
        assert!(passages
            .iter()
            .any(|p| p.heading_path == "Second heading" && p.start_line == 5));
    }

    #[test]
    fn shorter_run_does_not_close_a_fence() {
        let passages = small("````\n# inside\n```\n# still in\n````\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 5));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 7);
    }

    #[test]
    fn other_marker_does_not_close_a_fence() {
        let passages = small("```\n# inside\n~~~\n```\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 4));
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 6);
    }

    #[test]
    fn backtick_line_does_not_close_a_tilde_fence() {
        let passages = small("~~~\n# inside\n```\n~~~\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 4));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 6);
    }

    #[test]
    fn unclosed_fence_runs_to_the_end_of_the_file() {
        let passages = small("```\ncode line\n``` not a close\n# Hidden");
        assert_eq!(passages.len(), 1);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 4));
        assert_eq!(passages[0].heading_path, "");
    }

    #[test]
    fn fence_closes_on_a_marker_followed_only_by_spaces() {
        let passages = small("```\ncode\n```   \n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 5);
    }

    #[test]
    fn heading_table_and_fence_lines_inside_a_fence_are_content() {
        let passages = small("```\n# Not a heading\n| a |\n~~~\n```\n\n# Real");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 5));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "Real");
    }

    #[test]
    fn consecutive_pipe_lines_are_one_table() {
        let passages = small("| name | value |\n|------|-------|\nPlain line after the table.");
        assert_eq!(passages.len(), 2);
        assert_eq!(passages[0].text, "| name | value |\n|------|-------|");
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 2));
        assert_eq!(passages[1].text, "Plain line after the table.");
        assert_eq!((passages[1].start_line, passages[1].end_line), (3, 3));
    }

    #[test]
    fn leading_blanks_before_heading_fence_or_table_are_ignored() {
        let heading = small("Lead paragraph text.\n\t  ## Indented\n\nBody text.");
        assert_eq!(heading.len(), 2);
        assert_eq!(heading[1].heading_path, "Indented");
        assert_eq!(heading[1].start_line, 2);

        let fence = small("Lead paragraph text here.\n\t```\ncode line here\n\t```");
        assert_eq!(fence.len(), 2);
        assert_eq!((fence[1].start_line, fence[1].end_line), (2, 4));
        assert_eq!(fence[1].text, "\t```\ncode line here\n\t```");

        let table = small("Lead paragraph text here.\n\t| a | b | c |\n\t|---|---|---|");
        assert_eq!(table.len(), 2);
        assert_eq!((table[1].start_line, table[1].end_line), (2, 3));
        assert_eq!(table[1].text, "\t| a | b | c |\n\t|---|---|---|");
    }

    #[test]
    fn indented_closing_fence_ends_the_fence() {
        let passages = small("Lead paragraph text here.\n\t```\ncode line here\n\t```\n\n# After");
        assert_eq!(passages.len(), 3);
        assert_eq!((passages[1].start_line, passages[1].end_line), (2, 4));
        assert_eq!(passages[1].text, "\t```\ncode line here\n\t```");
        assert_eq!(passages[2].heading_path, "After");
        assert_eq!(passages[2].start_line, 6);
    }

    #[test]
    fn longer_closing_fence_closes() {
        let passages = small("```\ncode\n````\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 3));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 5);
    }

    #[test]
    fn backtick_fence_with_info_text_opens() {
        let passages = small("```rust\n# not heading\n```\n\n# After");
        assert_eq!(passages.len(), 2);
        assert_eq!((passages[0].start_line, passages[0].end_line), (1, 3));
        assert_eq!(passages[0].heading_path, "");
        assert_eq!(passages[1].heading_path, "After");
        assert_eq!(passages[1].start_line, 5);
    }

    /// A measure that charges 100 for every blank line, standing in for a tokenizer whose
    /// paragraph separator is not two free units: the plan undercounts the join.
    struct Gap;

    impl Measure for Gap {
        fn size(&self, text: &str) -> Result<usize> {
            Ok(text.chars().count() + 100 * text.matches("\n\n").count())
        }
    }

    static GAP: Gap = Gap;

    #[test]
    fn a_joined_passage_over_the_limit_is_split_into_its_blocks() {
        let paragraphs = (1..=5)
            .map(|n| format!("Paragraph {n} {}", "x".repeat(90)))
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut settings = config(300, 0);
        settings.measure = &GAP;
        let passages = chunk_text(&paragraphs, &settings).expect("chunks");
        assert!(passages.len() > 1);
        assert!(passages
            .iter()
            .all(|p| GAP.size(&p.text).is_ok_and(|n| n <= 300)));
        let joined = passages
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        assert_eq!(joined, paragraphs);
    }

    #[test]
    fn chunk_text_ignores_markdown_rules() {
        let content = "# Title\nbody line\n```\ncode\n```\n| a |";
        let plain = small_text(content);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].heading_path, "");
        assert_eq!((plain[0].start_line, plain[0].end_line), (1, 6));
        assert_eq!(plain[0].text, content);

        let markdown = small(content);
        assert!(markdown.iter().any(|p| p.heading_path == "Title"));
    }
}
