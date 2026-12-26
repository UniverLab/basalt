//! Splits a Markdown or text document into blocks and sections: the line-level parsing
//! that [`super`] packs into passages.

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Heading,
    Paragraph,
    Fence,
    Table,
    /// A run of sentences cut by `semantic`: a cut opens it, so it never repeats as overlap.
    Run,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) kind: Kind,
    /// Heading level (1 to 6); 0 for other blocks.
    pub(super) level: usize,
    /// Heading title; empty for other blocks.
    pub(super) title: String,
    /// 1-based first and last line, inclusive.
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) text: String,
    /// Size of `text` in the unit of the cut; set before the block is packed.
    pub(super) size: usize,
}

impl Block {
    pub(super) fn from_lines(kind: Kind, first: usize, lines: &[&str]) -> Result<Self> {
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

    pub(super) fn single(kind: Kind, line: usize, text: &str) -> Self {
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

    pub(super) fn repeatable(&self) -> bool {
        matches!(self.kind, Kind::Paragraph | Kind::Heading)
    }
}

pub(super) struct Section {
    pub(super) path: String,
    pub(super) blocks: Vec<Block>,
}

pub(super) fn parse_blocks(content: &str, markdown: bool) -> Result<Vec<Block>> {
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
pub(super) fn take_block(lines: &[&str], i: usize, markdown: bool) -> (Kind, usize) {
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

pub(super) fn starts_special_block(trimmed: &str) -> bool {
    heading(trimmed).is_some() || fence_open(trimmed).is_some() || trimmed.starts_with('|')
}

/// Index just past the last consecutive line from `i` (which satisfies `keep`) that satisfies `keep`.
pub(super) fn run_end(lines: &[&str], i: usize, keep: impl Fn(&str) -> bool) -> usize {
    let mut end = i + 1;
    while lines.get(end).is_some_and(|line| keep(line)) {
        end += 1;
    }
    end
}

pub(super) fn fence_end(lines: &[&str], open: usize, (marker, len): (char, usize)) -> usize {
    (open + 1..lines.len())
        .find(|&j| {
            lines
                .get(j)
                .is_some_and(|line| is_fence_close(line.trim_start(), marker, len))
        })
        .map_or(lines.len(), |j| j + 1)
}

pub(super) fn heading(trimmed: &str) -> Option<(usize, String)> {
    let level = trimmed.bytes().take_while(|&b| b == b'#').count();
    let rest = trimmed.get(level..)?;
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim_end();
    Some((level, title.to_owned()))
}

pub(super) fn fence_open(trimmed: &str) -> Option<(char, usize)> {
    let marker = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let len = trimmed.chars().take_while(|c| *c == marker).count();
    (len >= 3).then_some((marker, len))
}

pub(super) fn is_fence_close(trimmed: &str, marker: char, len: usize) -> bool {
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    run >= len
        && trimmed
            .get(run * marker.len_utf8()..)
            .is_some_and(|rest| rest.trim().is_empty())
}

pub(super) fn sections(blocks: Vec<Block>) -> Vec<Section> {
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

pub(super) fn heading_path(stack: &[(usize, String)]) -> String {
    stack
        .iter()
        .map(|(_, title)| title.as_str())
        .filter(|title| !title.is_empty())
        .collect::<Vec<_>>()
        .join(" > ")
}
