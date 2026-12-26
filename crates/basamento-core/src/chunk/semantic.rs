//! `semantic`: cuts where the meaning of neighbouring sentences changes. The sentence vectors
//! come from the caller (sync, from the cache); this module does no input or output. Runs of
//! sentences between cuts are packed up to the limit, as `recursive` packs paragraphs.

use super::{boundaries, pack, parse_blocks, sections, Block, Kind, Passage, Section};
use crate::contract::Cut;
use crate::error::{Error, Result};

/// Documents with fewer sentences than this are one run, apart from section starts.
const MIN_SENTENCES: usize = 4;

/// One sentence: a slice of one block, and the lines it covers.
struct Sentence {
    section: usize,
    block: usize,
    /// The slice as it sits in the block, with the white space that follows it.
    raw: String,
    /// The slice without its surrounding white space: what a vector is made of.
    text: String,
    start: usize,
    end: usize,
}

/// The sentences of a Markdown or plain text document, in document order. `semantic` takes one
/// vector per sentence of this list.
pub fn sentence_texts(text: &str, markdown: bool) -> Result<Vec<String>> {
    let sections = sections(parse_blocks(text, markdown)?);
    Ok(document_sentences(&sections)
        .into_iter()
        .map(|sentence| sentence.text)
        .collect())
}

/// Cuts a document into runs at the sentence cuts, then packs the runs of each section.
pub(super) fn chunk(text: &str, markdown: bool, cut: &Cut) -> Result<Vec<Passage>> {
    let vectors = cut.sentence_vectors.ok_or_else(|| {
        Error::Internal("semantic needs the sentence vectors; sync makes them".to_owned())
    })?;
    let sections = sections(parse_blocks(text, markdown)?);
    let sentences = document_sentences(&sections);
    if vectors.len() != sentences.len() {
        return Err(Error::Internal(format!(
            "{} sentence vectors for {} sentences",
            vectors.len(),
            sentences.len()
        )));
    }
    let cuts = cut_before(&sentences, vectors, cut.threshold);
    let mut passages = Vec::new();
    for (number, section) in sections.iter().enumerate() {
        let runs = runs_of(&sentences, &cuts, number);
        passages.extend(pack(runs, &section.path, cut)?);
    }
    Ok(passages)
}

/// Every sentence of every block, in document order.
fn document_sentences(sections: &[Section]) -> Vec<Sentence> {
    let mut out = Vec::new();
    let mut block_no = 0;
    for (section_no, section) in sections.iter().enumerate() {
        for block in &section.blocks {
            out.extend(block_sentences(block, section_no, block_no));
            block_no += 1;
        }
    }
    out
}

/// The sentences of one block. Its slices, joined, give back the block text.
fn block_sentences(block: &Block, section: usize, block_no: usize) -> Vec<Sentence> {
    boundaries(&block.text, 1)
        .windows(2)
        .filter_map(|pair| {
            let (from, to) = (*pair.first()?, *pair.get(1)?);
            let raw = block.text.get(from..to)?;
            let text = raw.trim();
            if text.is_empty() {
                return None;
            }
            let first = from + (raw.len() - raw.trim_start().len());
            Some(Sentence {
                section,
                block: block_no,
                raw: raw.to_owned(),
                text: text.to_owned(),
                start: line_in(block, first),
                end: line_in(block, first + text.len()),
            })
        })
        .collect()
}

/// The line of byte `byte` of `block`.
fn line_in(block: &Block, byte: usize) -> usize {
    block.start + block.text.get(..byte).unwrap_or("").matches('\n').count()
}

/// Whether a run opens before each sentence. A section start always opens one. Otherwise, with
/// at least [`MIN_SENTENCES`] sentences, a run opens where the distance to the sentence before
/// is at or above the threshold percentile of the distances within the sections.
fn cut_before(sentences: &[Sentence], vectors: &[Vec<f32>], threshold: f64) -> Vec<bool> {
    let mut cuts: Vec<bool> = sentences
        .iter()
        .enumerate()
        .map(|(i, sentence)| {
            let previous = i.checked_sub(1).and_then(|j| sentences.get(j));
            previous.is_none_or(|prev| prev.section != sentence.section)
        })
        .collect();
    if sentences.len() < MIN_SENTENCES {
        return cuts;
    }
    let pairs: Vec<(usize, f64)> = (1..sentences.len())
        .filter(|&i| cuts.get(i) == Some(&false))
        .filter_map(|i| Some((i, distance(vectors.get(i - 1)?, vectors.get(i)?))))
        .collect();
    let mut sorted: Vec<f64> = pairs.iter().map(|(_, d)| *d).collect();
    sorted.sort_by(f64::total_cmp);
    if let Some(limit) = percentile(&sorted, threshold) {
        for (i, d) in pairs {
            if let (true, Some(cut)) = (d >= limit, cuts.get_mut(i)) {
                *cut = true;
            }
        }
    }
    cuts
}

/// `1 - cosine similarity`. A zero vector has similarity 0, so its distance is 1.
fn distance(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm_a: f64 = a.iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
    let norm_b: f64 = b.iter().map(|x| f64::from(*x) * f64::from(*x)).sum();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 1.0;
    }
    1.0 - dot / (norm_a.sqrt() * norm_b.sqrt())
}

/// The value at rank `ceil(p * (n - 1))` of the sorted values, for `p` from 0 to 1.
fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let last = sorted.len().checked_sub(1)?;
    let target = p.clamp(0.0, 1.0) * f64::from(u32::try_from(last).ok()?);
    let rank = (0..=last).find(|&k| u32::try_from(k).is_ok_and(|k| f64::from(k) >= target))?;
    sorted.get(rank).copied()
}

/// The runs of one section, each a block of kind [`Kind::Run`] that never repeats as overlap.
fn runs_of(sentences: &[Sentence], cuts: &[bool], section: usize) -> Vec<Block> {
    let mut runs: Vec<Vec<&Sentence>> = Vec::new();
    for (i, sentence) in sentences.iter().enumerate() {
        if sentence.section != section {
            continue;
        }
        if cuts.get(i) == Some(&true) || runs.is_empty() {
            runs.push(Vec::new());
        }
        if let Some(run) = runs.last_mut() {
            run.push(sentence);
        }
    }
    runs.iter().map(|run| run_block(run)).collect()
}

/// Joins the sentences of a run: slices of one block as they are, blocks separated by a blank
/// line.
fn run_block(run: &[&Sentence]) -> Block {
    let mut text = String::new();
    let mut previous: Option<usize> = None;
    for sentence in run {
        if previous.is_some_and(|block| block != sentence.block) {
            text = text.trim_end().to_owned();
            text.push_str("\n\n");
            text.push_str(&sentence.text);
        } else {
            text.push_str(&sentence.raw);
        }
        previous = Some(sentence.block);
    }
    Block {
        kind: Kind::Run,
        level: 0,
        title: String::new(),
        start: run.first().map_or(1, |sentence| sentence.start),
        end: run.last().map_or(1, |sentence| sentence.end),
        text: text.trim().to_owned(),
        size: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentence(section: usize) -> Sentence {
        Sentence {
            section,
            block: 0,
            raw: String::new(),
            text: String::new(),
            start: 1,
            end: 1,
        }
    }

    #[test]
    fn percentile_takes_the_ceiling_rank() {
        let sorted = [0.1, 0.2, 0.3, 0.4, 0.5];
        assert_eq!(percentile(&sorted, 0.0), Some(0.1));
        assert_eq!(percentile(&sorted, 0.5), Some(0.3));
        assert_eq!(percentile(&sorted, 0.9), Some(0.5));
        assert_eq!(percentile(&sorted, 1.0), Some(0.5));
        let empty: [f64; 0] = [];
        assert_eq!(percentile(&empty, 0.5), None);
    }

    #[test]
    fn distance_is_one_minus_cosine_and_a_zero_vector_is_one() {
        assert!(distance(&[1.0, 0.0], &[2.0, 0.0]).abs() < 1e-9);
        assert!((distance(&[1.0, 0.0], &[0.0, 1.0]) - 1.0).abs() < 1e-9);
        assert_eq!(distance(&[0.0, 0.0], &[1.0, 0.0]), 1.0);
    }

    #[test]
    fn cut_at_the_top_percentile_of_distances() {
        let sentences: Vec<Sentence> = (0..5).map(|_| sentence(0)).collect();
        let a = vec![1.0_f32, 0.0];
        let b = vec![0.0_f32, 1.0];
        let vectors = vec![a.clone(), a.clone(), a.clone(), b.clone(), b];
        assert_eq!(
            cut_before(&sentences, &vectors, 0.9),
            [true, false, false, true, false]
        );
        assert_eq!(cut_before(&sentences, &vectors, 0.0), [true; 5]);
    }

    #[test]
    fn fewer_than_four_sentences_are_one_run_apart_from_sections() {
        let sentences = vec![sentence(0), sentence(0), sentence(1)];
        let a = vec![1.0_f32, 0.0];
        let b = vec![0.0_f32, 1.0];
        let vectors = vec![a, b.clone(), b];
        assert_eq!(cut_before(&sentences, &vectors, 0.0), [true, false, true]);
    }
}
