//! The real second pass: the cross-encoder run through ONNX Runtime on the CPU.
//!
//! Each question and passage is read as one input, `<s> question </s> </s> passage </s>`, the
//! layout of the XLM-RoBERTa models. The special token ids come from the loaded tokenizer, never
//! from constants. The question is cut to [`QUESTION_MAX`] tokens and the passage to what is
//! left of [`MAX_TOKENS`]. Runs are sequential and single-threaded and use a fixed batch, so the
//! same question gives the same scores on every run.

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

/// The four special tokens of a pair: the start, the two separators and the end.
const SPECIALS: usize = 4;

/// The ids of the special tokens a pair and a batch need, read from the tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Specials {
    /// The start token, `<s>`.
    pub start: u32,
    /// The end token, `</s>`, which also separates the question from the passage.
    pub end: u32,
    /// The padding token, `<pad>`.
    pub pad: u32,
}

/// One question and passage as the model reads them: token ids and token type ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// Token ids of the pair.
    pub ids: Vec<u32>,
    /// Token type ids of the pair; every one is 0.
    pub types: Vec<u32>,
}

/// Joins a question and a passage as `<s> question </s> </s> passage </s>`. The question is cut
/// to [`QUESTION_MAX`] tokens first, then the passage to the room that is left, so the result
/// never exceeds [`MAX_TOKENS`].
#[must_use]
pub fn assemble(question: &[u32], passage: &[u32], specials: Specials) -> Pair {
    let question = question.get(..QUESTION_MAX).unwrap_or(question);
    let room = MAX_TOKENS - SPECIALS - question.len();
    let passage = passage.get(..room).unwrap_or(passage);
    let mut ids = Vec::with_capacity(question.len() + passage.len() + SPECIALS);
    ids.push(specials.start);
    ids.extend_from_slice(question);
    ids.push(specials.end);
    ids.push(specials.end);
    ids.extend_from_slice(passage);
    ids.push(specials.end);
    let types = vec![0; ids.len()];
    Pair { ids, types }
}

/// The padded tensors of one batch, each row-major with `shape`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchLayout {
    /// `[pairs, longest pair]`.
    pub shape: [usize; 2],
    /// Token ids, padded with the padding token.
    pub ids: Vec<i64>,
    /// Attention mask: 1 for every real token, 0 for every padded position.
    pub mask: Vec<i64>,
    /// Token type ids, padded with 0.
    pub types: Vec<i64>,
}

/// Lays out a batch of pairs as padded tensors, padding on the right to the longest pair.
#[must_use]
pub fn batch_layout(pairs: &[Pair], pad: u32) -> BatchLayout {
    let len = pairs.iter().map(|pair| pair.ids.len()).max().unwrap_or(0);
    let mask = pairs
        .iter()
        .flat_map(|pair| (0..len).map(move |at| i64::from(at < pair.ids.len())))
        .collect();
    BatchLayout {
        shape: [pairs.len(), len],
        ids: padded(pairs, len, pad, |pair| &pair.ids),
        mask,
        types: padded(pairs, len, 0, |pair| &pair.types),
    }
}

/// The cross-encoder with its tokenizer.
pub struct CrossEncoder {
    session: Mutex<Session>,
    tokenizer: Tokenizer,
    specials: Specials,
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
        let specials = specials(&tokenizer)?;
        Ok(Self {
            session: Mutex::new(session),
            tokenizer,
            specials,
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
        let layout = batch_layout(pairs, self.specials.pad);
        let shape = layout.shape;
        let run_err = |err: ort::Error| Error::Model(format!("the model failed to run: {err}"));
        let input_ids = Tensor::from_array((shape, layout.ids)).map_err(run_err)?;
        let attention = Tensor::from_array((shape, layout.mask)).map_err(run_err)?;
        let mut session = self.session.lock().map_err(|_| {
            Error::Model("the reranker is unusable after an earlier failure".to_owned())
        })?;
        let outputs = if self.token_type_ids {
            let token_types = Tensor::from_array((shape, layout.types)).map_err(run_err)?;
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
            pairs.push(assemble(&question_ids, &passage_ids, self.specials));
        }
        for batch in pairs.chunks(BATCH) {
            scores.extend(self.run_batch(batch)?);
        }
        Ok(scores)
    }
}

/// The ids of the special tokens of a pair, read from the tokenizer. A tokenizer without one of
/// them is not a pair model.
fn specials(tokenizer: &Tokenizer) -> Result<Specials> {
    Ok(Specials {
        start: special(tokenizer, "<s>")?,
        end: special(tokenizer, "</s>")?,
        pad: special(tokenizer, "<pad>")?,
    })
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

    const SPEC: Specials = Specials {
        start: 0,
        end: 2,
        pad: 1,
    };

    /// A small tokenizer with the three special tokens of the model, defined in the test.
    const PAIR_VOCAB: &str = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,"pre_tokenizer":null,"post_processor":null,"decoder":null,"model":{"type":"WordLevel","vocab":{"<s>":0,"<pad>":1,"</s>":2,"<unk>":3},"unk_token":"<unk>"}}"#;

    fn tokenizer(json: &str) -> Tokenizer {
        Tokenizer::from_bytes(json.as_bytes()).expect("a valid tokenizer")
    }

    #[test]
    fn a_long_question_is_cut_to_256_tokens() {
        let question: Vec<u32> = (100..400).collect();
        let pair = assemble(&question, &[7, 8], SPEC);
        assert_eq!(pair.ids[0], 0);
        assert_eq!(&pair.ids[1..=QUESTION_MAX], &question[..QUESTION_MAX]);
        assert_eq!(pair.ids[QUESTION_MAX + 1], 2);
        assert_eq!(pair.ids[QUESTION_MAX + 2], 2);
        assert_eq!(pair.ids.len(), 1 + QUESTION_MAX + 2 + 2 + 1);
    }

    #[test]
    fn a_long_passage_is_cut_so_the_pair_fits_512_tokens() {
        let passage: Vec<u32> = (0..1000).collect();
        let pair = assemble(&[5, 6], &passage, SPEC);
        assert_eq!(pair.ids.len(), MAX_TOKENS);
        assert_eq!(pair.ids[0], 0);
        assert_eq!(pair.ids.last(), Some(&2));
    }

    #[test]
    fn the_pair_is_start_question_two_ends_passage_end() {
        let pair = assemble(&[5, 6], &[7], SPEC);
        assert_eq!(pair.ids, vec![0, 5, 6, 2, 2, 7, 2]);
        assert_eq!(pair.types, vec![0; 7]);
    }

    #[test]
    fn specials_are_read_from_the_tokenizer_by_name() {
        let found = specials(&tokenizer(PAIR_VOCAB)).expect("all three tokens");
        assert_eq!(
            found,
            Specials {
                start: 0,
                end: 2,
                pad: 1
            }
        );
    }

    #[test]
    fn a_tokenizer_without_the_end_token_is_not_a_pair_model() {
        let without_end = PAIR_VOCAB.replace(r#""</s>":2,"#, "");
        let err = specials(&tokenizer(&without_end)).expect_err("no end token");
        let text = err.to_string();
        assert!(text.contains("</s>"), "{text}");
        assert!(text.contains("not a pair model"), "{text}");
    }

    #[test]
    fn a_batch_is_padded_with_pad_and_masks_only_real_tokens() {
        let short = assemble(&[5], &[7], SPEC);
        let long = assemble(&[5, 6], &[7, 8], SPEC);
        let layout = batch_layout(&[short, long], SPEC.pad);
        assert_eq!(layout.shape, [2, 8]);
        assert_eq!(&layout.ids[..8], &[0, 5, 2, 2, 7, 2, 1, 1]);
        assert_eq!(&layout.mask[..8], &[1, 1, 1, 1, 1, 1, 0, 0]);
        assert_eq!(&layout.ids[8..], &[0, 5, 6, 2, 2, 7, 8, 2]);
        assert_eq!(&layout.mask[8..], &[1; 8]);
        assert_eq!(layout.types, vec![0; 16]);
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
