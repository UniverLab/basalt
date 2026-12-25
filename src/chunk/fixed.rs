//! `fixed`: equal windows of the unit, cut without regard to sections. Only `fixed` crosses
//! headings: a window takes the heading path that all of its lines share.

use super::{longest_prefix, parse_blocks, sections, Passage, Section};
use crate::contract::Cut;
use crate::error::Result;

/// Cuts `text` into windows of at most the limit. Each window after the first repeats the last
/// `overlap` units of the window before it.
pub(super) fn chunk(text: &str, markdown: bool, cut: &Cut) -> Result<Vec<Passage>> {
    let spans = heading_spans(&sections(parse_blocks(text, markdown)?));
    let mut passages = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let end = start + longest_prefix(text.get(start..).unwrap_or(""), cut)?;
        if let Some(passage) = window(text, start, end, &spans) {
            passages.push(passage);
        }
        if end >= text.len() {
            break;
        }
        start = next_start(text, start, end, cut)?;
    }
    Ok(passages)
}

/// First and last line of a section, and its heading path.
fn heading_spans(sections: &[Section]) -> Vec<(usize, usize, String)> {
    sections
        .iter()
        .filter_map(|section| {
            let first = section.blocks.first()?.start;
            let last = section.blocks.last()?.end;
            Some((first, last, section.path.clone()))
        })
        .collect()
}

/// The passage for the bytes `start..end` of `text`, without the white space at its ends, or
/// nothing when that is empty.
fn window(
    text: &str,
    start: usize,
    end: usize,
    spans: &[(usize, usize, String)],
) -> Option<Passage> {
    let raw = text.get(start..end)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let first = start + (raw.len() - raw.trim_start().len());
    let last = first + trimmed.len();
    let start_line = line_at(text, first);
    let end_line = line_at(text, last);
    Some(Passage {
        heading_path: common_path(spans, start_line, end_line),
        start_line,
        end_line,
        page_start: None,
        page_end: None,
        text: trimmed.to_owned(),
    })
}

/// The 1-based line that holds byte `byte` of `text`.
fn line_at(text: &str, byte: usize) -> usize {
    1 + text.get(..byte).unwrap_or("").matches('\n').count()
}

/// The heading path shared by every section that the lines `first..=last` touch, segment by
/// segment; empty when they share none.
fn common_path(spans: &[(usize, usize, String)], first: usize, last: usize) -> String {
    let mut common: Option<Vec<&str>> = None;
    for (from, to, path) in spans {
        if *from > last || *to < first {
            continue;
        }
        let segments = segments(path);
        common = Some(match common {
            None => segments,
            Some(previous) => previous
                .iter()
                .zip(segments.iter())
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| *a)
                .collect(),
        });
    }
    common.unwrap_or_default().join(" > ")
}

fn segments(path: &str) -> Vec<&str> {
    if path.is_empty() {
        Vec::new()
    } else {
        path.split(" > ").collect()
    }
}

/// Where the next window starts: the earliest character whose tail up to `end` still fits in
/// the overlap, so the next window repeats that tail. Without overlap it starts at `end`.
fn next_start(text: &str, start: usize, end: usize, cut: &Cut) -> Result<usize> {
    if cut.limits.overlap_chars == 0 {
        return Ok(end);
    }
    let candidates: Vec<usize> = text
        .get(start..end)
        .unwrap_or("")
        .char_indices()
        .skip(1)
        .map(|(offset, _)| start + offset)
        .collect();
    let index = first_fit(candidates.len(), |k| -> Result<bool> {
        let tail = text
            .get(candidates.get(k).copied().unwrap_or(end)..end)
            .unwrap_or("");
        Ok(cut.measure.size(tail)? <= cut.limits.overlap_chars)
    })?;
    Ok(candidates.get(index).copied().unwrap_or(end))
}

/// The first index in `0..count` at which `fits` holds, given that it holds from some index on;
/// `count` when it never does. Found by binary search, so `fits` runs a logarithmic number of
/// times.
pub(super) fn first_fit<E>(
    count: usize,
    mut fits: impl FnMut(usize) -> std::result::Result<bool, E>,
) -> std::result::Result<usize, E> {
    let (mut lo, mut hi) = (0, count);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if fits(mid)? {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Ok(lo)
}
