//! The real second pass: the cross-encoder run through ONNX Runtime on the CPU.
//!
//! Each question and passage is read as one input, `[CLS] question [SEP] passage [SEP]`. The
//! question is cut to [`QUESTION_MAX`] tokens and the passage to what is left of
//! [`MAX_TOKENS`]. Runs are sequential and single-threaded and use a fixed batch, so the same
//! question gives the same scores on every run.

use std::path::Path;
use std::sync::Mutex;

use ort::session::Session;
use ort::value::Tensor;
use tokenizers::Tokenizer;

use super::Reranker;
use crate::error::{Error, Result};

/// Pairs per inference call.
const BATCH: usize = 16;

/// Longest input the model reads, special tokens included.
pub const MAX_TOKENS: usize = 512;

/// Longest question the model reads, in tokens; a longer one is cut.
pub const QUESTION_MAX: usize = 256;

/// The three special tokens of a pair: `[CLS]`, the separator, and padding.
const SPECIALS: usize = 3;

/// One question and passage as the model reads them: token ids and segment ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// Token ids of the pair.
    pub ids: Vec<u32>,
    /// Token type ids of the pair.
    pub types: Vec<u32>,
}

/// Joins a question and a passage the way the model was trained: `[CLS] q [SEP]` is segment
/// 0, `p [SEP]` is segment 1. The question is cut to [`QUESTION_MAX`] tokens first, then the
/// passage to the room that is left, so the result never exceeds [`MAX_TOKENS`].
#[must_use]
pub fn assemble(question: &[u32], passage: &[u32], cls: u32, sep: u32) -> Pair {
    let question = question.get(..QUESTION_MAX).unwrap_or(question);
    let room = MAX_TOKENS - SPECIALS - question.len();
    let passage = passage.get(..room).unwrap_or(passage);
    let mut ids = Vec::with_capacity(question.len() + passage.len() + SPECIALS);
    ids.push(cls);
    ids.extend_from_slice(question);
    ids.push(sep);
    let first_segment_b = ids.len();
    ids.extend_from_slice(passage);
    ids.push(sep);
    let types = (0..ids.len())
        .map(|at| u32::from(at >= first_segment_b))
        .collect();
    Pair { ids, types }
}

/// The cross-encoder with its tokenizer.
pub struct CrossEncoder {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    cls: u32,
    sep: u32,
    pad: u32,
    token_type_ids: bool,
}

impl CrossEncoder {
    /// Loads the model and tokenizer files. ONNX Runtime must already be loaded.
    pub fn new(model: &Path, tokenizer: &Path) -> Result<Self> {
        let builder = Session::builder().map_err(load_err)?;
        let mut builder = builder.with_intra_threads(1).map_err(load_err)?;
        let session = builder.commit_from_file(model).map_err(load_err)?;
        let token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");
        let tokenizer = Tokenizer::from_file(tokenizer)
            .map_err(|err| Error::Model(format!("the tokenizer could not be loaded: {err}")))?;
        let cls = special(&tokenizer, "[CLS]")?;
        let sep = special(&tokenizer, "[SEP]")?;
        let pad = special(&tokenizer, "[PAD]")?;
        Ok(Self {
            session: Mutex::new(session),
            tokenizer,
            cls,
            sep,
            pad,
            token_type_ids,
        })
    }

    /// Token ids of `text` without special tokens.
    fn ids(&self, text: &str) -> Result<Vec<u32>> {
        self.tokenizer
            .encode(text, false)
            .map(|encoding| encoding.get_ids().to_vec())
            .map_err(|err| Error::Model(format!("the tokenizer failed: {err}")))
    }

    /// Runs one batch of pairs and returns the score of each.
    fn run_batch(&self, pairs: &[Pair]) -> Result<Vec<f32>> {
        let len = pairs.iter().map(|pair| pair.ids.len()).max().unwrap_or(0);
        let shape = [pairs.len(), len];
        let ids = padded(pairs, len, self.pad, |pair| &pair.ids);
        let mask: Vec<i64> = pairs
            .iter()
            .flat_map(|pair| (0..len).map(move |at| i64::from(at < pair.ids.len())))
            .collect();
        let types = padded(pairs, len, 0, |pair| &pair.types);
        let run_err = |err: ort::Error| Error::Model(format!("the model failed to run: {err}"));
        let input_ids = Tensor::from_array((shape, ids)).map_err(run_err)?;
        let attention = Tensor::from_array((shape, mask)).map_err(run_err)?;
        let mut session = self.session.lock().map_err(|_| {
            Error::Model("the reranker is unusable after an earlier failure".to_owned())
        })?;
        let outputs = if self.token_type_ids {
            let token_types = Tensor::from_array((shape, types)).map_err(run_err)?;
            session.run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention,
                "token_type_ids" => token_types,
            ])
        } else {
            session.run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention,
            ])
        }
        .map_err(run_err)?;
        let first = outputs
            .iter()
            .next()
            .map(|(_, value)| value)
            .ok_or_else(|| Error::Model("the model returned no output".to_owned()))?;
        let (_, data) = first.try_extract_tensor::<f32>().map_err(run_err)?;
        first_column(data, pairs.len())
    }
}

impl Reranker for CrossEncoder {
    fn score(&self, question: &str, passages: &[&str]) -> Result<Vec<f32>> {
        let question_ids = self.ids(question)?;
        let mut scores = Vec::with_capacity(passages.len());
        let mut pairs = Vec::with_capacity(passages.len());
        for passage in passages {
            let passage_ids = self.ids(passage)?;
            pairs.push(assemble(&question_ids, &passage_ids, self.cls, self.sep));
        }
        for batch in pairs.chunks(BATCH) {
            scores.extend(self.run_batch(batch)?);
        }
        Ok(scores)
    }
}

/// The id of a special token the tokenizer must know.
fn special(tokenizer: &Tokenizer, token: &str) -> Result<u32> {
    tokenizer.token_to_id(token).ok_or_else(|| {
        Error::Model(format!(
            "the tokenizer has no {token} token; it is not a pair model"
        ))
    })
}

/// Lays out one id column per pair, padded on the right to `len` with `fill`.
fn padded(pairs: &[Pair], len: usize, fill: u32, pick: fn(&Pair) -> &Vec<u32>) -> Vec<i64> {
    pairs
        .iter()
        .flat_map(|pair| {
            let values = pick(pair);
            (0..len).map(move |at| i64::from(values.get(at).copied().unwrap_or(fill)))
        })
        .collect()
}

/// The first value of each row of a `[batch, width]` output: the score of each pair.
fn first_column(data: &[f32], batch: usize) -> Result<Vec<f32>> {
    if batch == 0 {
        return Ok(Vec::new());
    }
    let width = data.len() / batch;
    (0..batch)
        .map(|row| {
            data.get(row * width)
                .copied()
                .ok_or_else(|| Error::Model("the model output does not match its input".to_owned()))
        })
        .collect()
}

fn load_err(err: impl std::fmt::Display) -> Error {
    Error::Model(format!("the reranker could not be loaded: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_question_is_cut_to_256_tokens() {
        let question: Vec<u32> = (100..400).collect();
        let pair = assemble(&question, &[7, 8], 1, 2);
        assert_eq!(pair.ids[0], 1);
        assert_eq!(&pair.ids[1..=QUESTION_MAX], &question[..QUESTION_MAX]);
        assert_eq!(pair.ids[QUESTION_MAX + 1], 2);
        assert_eq!(pair.ids.len(), 1 + QUESTION_MAX + 1 + 2 + 1);
    }

    #[test]
    fn a_long_passage_is_cut_so_the_pair_fits_512_tokens() {
        let passage: Vec<u32> = (0..1000).collect();
        let pair = assemble(&[5, 6], &passage, 1, 2);
        assert_eq!(pair.ids.len(), MAX_TOKENS);
        assert_eq!(pair.ids.last(), Some(&2));
    }

    #[test]
    fn the_second_segment_starts_after_the_first_separator() {
        let pair = assemble(&[5, 6], &[7], 1, 2);
        assert_eq!(pair.ids, vec![1, 5, 6, 2, 7, 2]);
        assert_eq!(pair.types, vec![0, 0, 0, 0, 1, 1]);
    }

    #[test]
    fn first_column_reads_one_score_per_row() {
        let scores = first_column(&[0.5, 9.0, -1.0, 9.0], 2).unwrap();
        assert_eq!(scores, vec![0.5, -1.0]);
        assert!(first_column(&[], 0).unwrap().is_empty());
    }

    #[test]
    fn load_error_says_the_reranker_could_not_be_loaded() {
        let text = load_err("file not found").to_string();
        assert_eq!(text, "the reranker could not be loaded: file not found");
    }
}
