//! Packs PDF paragraphs, each with its page, into passages. Shares the splitting helpers of
//! [`super`].

use super::{split_fit, Passage};
use crate::contract::Cut;
use crate::error::Result;

/// Packs the paragraphs of a PDF, each with the page it starts on, into passages no longer
/// than the limit. A passage that does not fit opens with the trailing paragraphs of the
/// previous one, up to the overlap. A paragraph over the limit is cut by its measure.
pub fn chunk_pages(paragraphs: &[(usize, String)], cut: &Cut) -> Result<Vec<Passage>> {
    let max = cut.limits.max_chars;
    let sizes = paragraphs
        .iter()
        .map(|paragraph| cut.measure.size(&paragraph.1))
        .collect::<Result<Vec<usize>>>()?;
    let mut passages = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let len = sizes.get(index).copied().unwrap_or(0);
        if len > max {
            flush_pages(&mut run, paragraphs, cut, &mut passages)?;
            for piece in split_fit(&paragraph.1, cut)? {
                passages.push(page_passage(&[(paragraph.0, piece.as_str())]));
            }
            continue;
        }
        if !run.is_empty() && size_of(&run, &sizes) + len > max {
            push_pages(&texts(&run, paragraphs), cut, &mut passages)?;
            run = overlap_tail(&run, &sizes, cut.limits.overlap_chars);
            if size_of(&run, &sizes) + len > max {
                run.clear();
            }
        }
        run.push(index);
    }
    flush_pages(&mut run, paragraphs, cut, &mut passages)?;
    Ok(passages)
}

fn flush_pages(
    run: &mut Vec<usize>,
    paragraphs: &[(usize, String)],
    cut: &Cut,
    passages: &mut Vec<Passage>,
) -> Result<()> {
    if !run.is_empty() {
        push_pages(&texts(run, paragraphs), cut, passages)?;
        run.clear();
    }
    Ok(())
}

/// Pushes the passage for `run`, or one passage per paragraph when the joined text measures
/// over the limit: the separator between paragraphs is counted flat, which a token measure
/// can exceed. Each paragraph fits on its own, so no passage exceeds the limit.
fn push_pages(run: &[(usize, &str)], cut: &Cut, passages: &mut Vec<Passage>) -> Result<()> {
    let joined = page_passage(run);
    if run.len() > 1 && cut.measure.size(&joined.text)? > cut.limits.max_chars {
        for item in run {
            passages.push(page_passage(std::slice::from_ref(item)));
        }
    } else {
        passages.push(joined);
    }
    Ok(())
}

/// Size a run takes, each paragraph counted with its separator.
fn size_of(run: &[usize], sizes: &[usize]) -> usize {
    run.iter()
        .map(|&index| sizes.get(index).copied().unwrap_or(0) + 2)
        .sum()
}

/// The trailing paragraphs of a run that fit in the overlap.
fn overlap_tail(run: &[usize], sizes: &[usize], overlap: usize) -> Vec<usize> {
    let mut tail = Vec::new();
    let mut used = 0;
    for &index in run.iter().rev() {
        used += sizes.get(index).copied().unwrap_or(0) + 2;
        if used > overlap {
            break;
        }
        tail.push(index);
    }
    tail.reverse();
    tail
}

/// The page and text of each paragraph of a run, as [`page_passage`] takes them.
fn texts<'a>(run: &[usize], paragraphs: &'a [(usize, String)]) -> Vec<(usize, &'a str)> {
    run.iter()
        .filter_map(|&index| paragraphs.get(index))
        .map(|item| (item.0, item.1.as_str()))
        .collect()
}

/// A PDF passage from paragraphs (page, text), with the pages it spans.
fn page_passage(run: &[(usize, &str)]) -> Passage {
    let pages: Vec<usize> = run.iter().map(|(page, _)| *page).collect();
    Passage {
        heading_path: String::new(),
        start_line: 0,
        end_line: 0,
        page_start: pages.first().copied(),
        page_end: pages.last().copied(),
        text: run
            .iter()
            .map(|(_, text)| *text)
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}
