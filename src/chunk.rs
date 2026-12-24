//! Splits Markdown and plain text into passages.
//!
//! Blocks (headings, paragraphs, fenced code, tables) are the units that are
//! packed into passages. A passage never spans two sections, a fenced code block
//! or table is never cut unless it alone is over the limit, and the next passage
//! opens with the trailing paragraphs of the previous one.

use crate::config::Config;

/// One passage of a document, with where it sits in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    /// Heading titles from the top of the document down to this section, joined with " > ".
    pub heading_path: String,
    /// First line of the passage, 1-based.
    pub start_line: usize,
    /// Last line of the passage, 1-based and inclusive.
    pub end_line: usize,
    pub text: String,
}

/// Splits Markdown into passages by heading, then by paragraph.
#[must_use]
pub fn chunk_markdown(content: &str, config: &Config) -> Vec<Passage> {
    chunk_sections(sections(parse_blocks(content, true)), config)
}

/// Splits plain text into passages by paragraph (blank lines separate paragraphs).
#[must_use]
pub fn chunk_text(content: &str, config: &Config) -> Vec<Passage> {
    chunk_sections(sections(parse_blocks(content, false)), config)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Heading,
    Paragraph,
    Fence,
    Table,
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
}

impl Block {
    fn from_lines(kind: Kind, first: usize, lines: &[&str]) -> Self {
        let (level, title) = match kind {
            Kind::Heading => heading(lines[0].trim_start()).unwrap_or_default(),
            _ => (0, String::new()),
        };
        Self {
            kind,
            level,
            title,
            start: first + 1,
            end: first + lines.len(),
            text: lines.join("\n"),
        }
    }

    fn single(kind: Kind, line: usize, text: &str) -> Self {
        Self {
            kind,
            level: 0,
            title: String::new(),
            start: line,
            end: line,
            text: text.to_owned(),
        }
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }
}

struct Section {
    path: String,
    blocks: Vec<Block>,
}

fn parse_blocks(content: &str, markdown: bool) -> Vec<Block> {
    let lines: Vec<&str> = content.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim().is_empty() {
            i += 1;
            continue;
        }
        let (kind, end) = take_block(&lines, i, markdown);
        blocks.push(Block::from_lines(kind, i, &lines[i..end]));
        i = end;
    }
    blocks
}

/// Returns the kind of the block starting at `i` and the index just past its last line.
fn take_block(lines: &[&str], i: usize, markdown: bool) -> (Kind, usize) {
    let trimmed = lines[i].trim_start();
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
    while end < lines.len() && keep(lines[end]) {
        end += 1;
    }
    end
}

fn fence_end(lines: &[&str], open: usize, (marker, len): (char, usize)) -> usize {
    (open + 1..lines.len())
        .find(|&j| is_fence_close(lines[j].trim_start(), marker, len))
        .map_or(lines.len(), |j| j + 1)
}

fn heading(trimmed: &str) -> Option<(usize, String)> {
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    let rest = &trimmed[level..];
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
    run >= len && trimmed[run * marker.len_utf8()..].trim().is_empty()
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
            stack.truncate(block.level - 1);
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

fn chunk_sections(sections: Vec<Section>, config: &Config) -> Vec<Passage> {
    sections
        .into_iter()
        .flat_map(|section| pack(section.blocks, &section.path, config))
        .collect()
}

/// Groups the blocks of one section into passages no longer than the limit.
fn pack(blocks: Vec<Block>, path: &str, config: &Config) -> Vec<Passage> {
    let max = config.max_passage_chars;
    let mut groups: Vec<Vec<Block>> = Vec::new();
    let mut current: Vec<Block> = Vec::new();
    // Blocks in `current` that are not carried-over overlap.
    let mut fresh = 0;
    for block in blocks {
        if block.len() > max {
            if fresh > 0 {
                groups.push(std::mem::take(&mut current));
            }
            current.clear();
            fresh = 0;
            groups.extend(cut(&block, max).into_iter().map(|piece| vec![piece]));
            continue;
        }
        if fresh > 0 && size(&current) + 2 + block.len() > max {
            let tail = overlap_tail(&current, config, &block);
            groups.push(std::mem::replace(&mut current, tail));
            fresh = 0;
        }
        current.push(block);
        fresh += 1;
    }
    if fresh > 0 {
        groups.push(current);
    }
    groups.iter().map(|group| passage(group, path)).collect()
}

/// Trailing paragraphs of a flushed passage that open the next one (never code or tables).
fn overlap_tail(flushed: &[Block], config: &Config, next: &Block) -> Vec<Block> {
    let mut tail = Vec::new();
    let mut used = 0;
    for block in flushed.iter().rev() {
        let carries = matches!(block.kind, Kind::Paragraph | Kind::Heading);
        if !carries || used + block.len() > config.overlap_chars {
            break;
        }
        used += block.len();
        tail.push(block.clone());
    }
    tail.reverse();
    if size(&tail) + 2 + next.len() > config.max_passage_chars {
        tail.clear();
    }
    tail
}

/// Character count of blocks joined with blank lines.
fn size(blocks: &[Block]) -> usize {
    blocks.iter().map(Block::len).sum::<usize>() + 2 * blocks.len().saturating_sub(1)
}

fn passage(group: &[Block], path: &str) -> Passage {
    let first = &group[0];
    let last = &group[group.len() - 1];
    Passage {
        heading_path: path.to_owned(),
        start_line: first.start,
        end_line: last.end,
        text: group
            .iter()
            .map(|block| block.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

/// Splits one block that is over the limit into pieces, by line, then by character.
fn cut(block: &Block, max: usize) -> Vec<Block> {
    let mut pieces = Vec::new();
    let mut piece: Option<Block> = None;
    for (offset, line) in block.text.lines().enumerate() {
        let line_no = block.start + offset;
        for part in split_chars(line, max) {
            let len = part.chars().count();
            if let Some(open) = piece.as_mut().filter(|p| p.len() + 1 + len <= max) {
                open.text.push('\n');
                open.text.push_str(&part);
                open.end = line_no;
                continue;
            }
            if let Some(done) = piece.replace(Block::single(block.kind, line_no, &part)) {
                pieces.push(done);
            }
        }
    }
    pieces.extend(piece);
    pieces
}

fn split_chars(line: &str, max: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max {
        return vec![line.to_owned()];
    }
    chars
        .chunks(max)
        .map(|part| part.iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(max: usize, overlap: usize) -> Config {
        Config {
            max_passage_chars: max,
            overlap_chars: overlap,
            model: crate::embed::MODEL_ID.to_owned(),
        }
    }

    #[test]
    fn hash_inside_a_fence_is_not_a_heading() {
        let content = "# Real\n\n```\n# not a heading\n```\n\nAfter the code.\n";
        let passages = chunk_markdown(content, &config(1600, 200));
        assert!(passages.iter().all(|p| p.heading_path == "Real"));
        assert!(passages.iter().any(|p| p.text.contains("# not a heading")));
    }

    #[test]
    fn table_is_not_cut_when_it_fits() {
        let table = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |";
        let content = format!("Intro paragraph text here.\n\n{table}\n\nAfter.\n");
        let passages = chunk_markdown(&content, &config(50, 10));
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
        let passages = chunk_markdown(content, &config(1600, 200));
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
        let passages = chunk_text(&body, &config(90, 40));
        assert!(passages.len() > 1);
        assert!(passages.iter().all(|p| p.text.chars().count() <= 90));
        assert!(passages[1].text.starts_with("Paragraph number 2"));
    }

    #[test]
    fn overlong_line_is_cut_by_characters() {
        let line = "x".repeat(250);
        let passages = chunk_text(&line, &config(100, 10));
        assert_eq!(passages.len(), 3);
        assert_eq!(passages[0].start_line, 1);
        assert_eq!(passages[2].end_line, 1);
    }
}
