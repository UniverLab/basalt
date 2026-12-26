//! The real embedder: an embedding model run through ONNX Runtime on the CPU. The model, its
//! pooling, prefixes and token limit come from a [`Model`]; the vector size is measured at load.

use ort::session::Session;
use ort::value::Tensor;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

use super::catalogue::Pooling;
use super::Embedder;
use super::Model;
use crate::error::{Error, Result};

/// Passages per inference call; bounds memory on large folders.
const BATCH: usize = 16;

/// An embedding model with its tokenizer, ready to answer.
pub struct OnnxEmbedder {
    session: Session,
    tokenizer: Tokenizer,
    token_type_ids: bool,
    identity: String,
    pooling: Pooling,
    query_prefix: String,
    passage_prefix: String,
    max_tokens: usize,
    dimensions: usize,
}

impl OnnxEmbedder {
    /// Loads the model and tokenizer files of `model`. ONNX Runtime must already be loaded.
    /// The vector size is read from one probe run, so it is the model's own.
    pub fn new(model: &Model) -> Result<Self> {
        let builder = Session::builder().map_err(load_err)?;
        let mut builder = builder.with_intra_threads(4).map_err(load_err)?;
        let session = builder
            .commit_from_file(&model.files.model)
            .map_err(load_err)?;
        let token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");
        let mut tokenizer = Tokenizer::from_file(&model.files.tokenizer)
            .map_err(|err| Error::Model(format!("the tokenizer could not be loaded: {err}")))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: model.max_tokens,
                ..Default::default()
            }))
            .map_err(|err| Error::Model(err.to_string()))?;
        tokenizer.with_padding(Some(PaddingParams::default()));
        let mut embedder = Self {
            session,
            tokenizer,
            token_type_ids,
            identity: model.identity.clone(),
            pooling: model.pooling,
            query_prefix: model.query_prefix.clone(),
            passage_prefix: model.passage_prefix.clone(),
            max_tokens: model.max_tokens,
            dimensions: 0,
        };
        let probe = embedder.run_batch(&[String::new()])?;
        embedder.dimensions = probe.first().map_or(0, Vec::len);
        if embedder.dimensions == 0 {
            return Err(Error::Model(
                "the model returned an empty vector".to_owned(),
            ));
        }
        Ok(embedder)
    }

    /// Runs one batch of already prefixed texts.
    fn run_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let encodings = self
            .tokenizer
            .encode_batch(texts.to_vec(), true)
            .map_err(|err| Error::Model(err.to_string()))?;
        let batch = encodings.len();
        let len = encodings.first().map_or(0, |e| e.get_ids().len());
        let flat = |pick: fn(&tokenizers::Encoding) -> &[u32]| -> Vec<i64> {
            encodings
                .iter()
                .flat_map(|e| pick(e).iter().map(|&v| i64::from(v)))
                .collect()
        };
        let ids = flat(|e| e.get_ids());
        let mask = flat(|e| e.get_attention_mask());
        let types = flat(|e| e.get_type_ids());
        let shape = [batch, len];
        let run_err = |err: ort::Error| Error::Model(format!("the model failed to run: {err}"));
        let input_ids = Tensor::from_array((shape, ids)).map_err(run_err)?;
        let attention = Tensor::from_array((shape, mask.clone())).map_err(run_err)?;
        let outputs = if self.token_type_ids {
            let token_types = Tensor::from_array((shape, types)).map_err(run_err)?;
            self.session.run(ort::inputs![
                "input_ids" => input_ids,
                "attention_mask" => attention,
                "token_type_ids" => token_types,
            ])
        } else {
            self.session.run(ort::inputs![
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
        let (out_shape, data) = first.try_extract_tensor::<f32>().map_err(run_err)?;
        let dims = out_shape
            .iter()
            .map(|&d| {
                usize::try_from(d)
                    .map_err(|_| Error::Model(format!("the model returned a dimension of {d}")))
            })
            .collect::<Result<Vec<_>>>()?;
        pool(data, &dims, &mask, self.pooling)
    }
}

impl Embedder for OnnxEmbedder {
    fn model_id(&self) -> &str {
        &self.identity
    }

    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn max_tokens(&self) -> usize {
        self.max_tokens
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(BATCH) {
            let prefixed_chunk: Vec<String> = chunk
                .iter()
                .map(|text| format!("{}{text}", self.passage_prefix))
                .collect();
            vectors.extend(self.run_batch(&prefixed_chunk)?);
        }
        Ok(vectors)
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        let mut vectors = self.run_batch(&[format!("{}{text}", self.query_prefix)])?;
        vectors
            .pop()
            .ok_or_else(|| Error::Model("the model returned no vector for the query".to_owned()))
    }

    fn count_tokens(&self, text: &str) -> Result<usize> {
        self.tokenizer
            .encode(text, false)
            .map(|encoding| encoding.get_ids().len())
            .map_err(|err| Error::Model(format!("the tokenizer could not count tokens: {err}")))
    }
}

fn load_err(err: impl std::fmt::Display) -> Error {
    Error::Model(format!("the model could not be loaded: {err}"))
}

/// Pools token states into one unit vector per row: the mean over the attention mask, or the
/// first token's state for `cls`.
///
/// `data` is laid out as `[batch, tokens, dims]`, `mask` as `[batch, tokens]`.
pub fn pool(data: &[f32], dims: &[usize], mask: &[i64], pooling: Pooling) -> Result<Vec<Vec<f32>>> {
    let [batch, tokens, width] = match dims {
        [b, t, w] => [*b, *t, *w],
        _ => return Err(Error::Model(format!("unexpected output shape {dims:?}"))),
    };
    if data.len() != batch * tokens * width || mask.len() != batch * tokens {
        return Err(Error::Model(
            "the model output does not match its input".to_owned(),
        ));
    }
    (0..batch)
        .map(|b| match pooling {
            Pooling::Mean => pooled_row(data, mask, b, tokens, width),
            Pooling::Cls => first_row(data, b, tokens, width),
        })
        .collect()
}

/// The state of the first token of row `b`, scaled to unit length.
fn first_row(data: &[f32], b: usize, tokens: usize, width: usize) -> Result<Vec<f32>> {
    let start = b * tokens * width;
    let row = data
        .get(start..start + width)
        .ok_or_else(|| Error::Model("the model output does not match its input".to_owned()))?;
    Ok(unit(row.to_vec()))
}

/// Scales a vector to unit length; a zero vector stays zero.
fn unit(mut sum: Vec<f32>) -> Vec<f32> {
    let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        sum.iter_mut().for_each(|v| *v /= norm);
    }
    sum
}

/// The mean of the unmasked token vectors of one sentence, scaled to unit length.
fn pooled_row(
    data: &[f32],
    mask: &[i64],
    b: usize,
    tokens: usize,
    width: usize,
) -> Result<Vec<f32>> {
    let short = || Error::Model("the model output does not match its input".to_owned());
    let mut sum = vec![0.0_f32; width];
    let mut count = 0.0_f32;
    for t in 0..tokens {
        let at = b * tokens + t;
        if *mask.get(at).ok_or_else(short)? == 0 {
            continue;
        }
        count += 1.0;
        let row = data.get(at * width..(at + 1) * width).ok_or_else(short)?;
        sum.iter_mut().zip(row).for_each(|(s, v)| *s += v);
    }
    let count = count.max(1.0);
    sum.iter_mut().for_each(|s| *s /= count);
    Ok(unit(sum))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooling_averages_unmasked_tokens_and_normalises() {
        // One batch, two tokens, two dims; the second token is padding.
        let data = [3.0, 0.0, 9.0, 9.0];
        let vectors = pool(&data, &[1, 2, 2], &[1, 0], Pooling::Mean).unwrap();
        assert_eq!(vectors.len(), 1);
        assert!((vectors[0][0] - 1.0).abs() < 1e-6);
        assert!(vectors[0][1].abs() < 1e-6);
    }

    #[test]
    fn pooling_rejects_a_shape_that_does_not_match() {
        assert!(pool(&[1.0, 2.0], &[1, 2, 2], &[1, 1], Pooling::Mean).is_err());
        assert!(pool(&[1.0], &[1, 1], &[1], Pooling::Mean).is_err());
    }

    #[test]
    fn cls_pooling_takes_the_first_token_only() {
        // Two tokens, two dims: the first token is [3, 4], so the unit vector is [0.6, 0.8].
        let vectors = pool(&[3.0, 4.0, 9.0, 9.0], &[1, 2, 2], &[1, 1], Pooling::Cls).unwrap();
        assert!((vectors[0][0] - 0.6).abs() < 1e-6);
        assert!((vectors[0][1] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn pooling_a_fully_masked_row_gives_zeros_not_nan() {
        let vectors = pool(&[5.0, 5.0], &[1, 2, 1], &[0, 0], Pooling::Mean).unwrap();
        assert_eq!(vectors, vec![vec![0.0]]);
        assert!(vectors[0][0].is_finite());
    }

    #[test]
    fn pooling_keeps_each_batch_row_apart() {
        // Two rows of one token and one dim: row 0 is [3], row 1 is [4].
        let vectors = pool(&[3.0, 4.0], &[2, 1, 1], &[1, 1], Pooling::Mean).unwrap();
        assert_eq!(vectors.len(), 2);
        assert!((vectors[0][0] - 1.0).abs() < 1e-6);
        assert!((vectors[1][0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pooling_refuses_a_mask_of_the_wrong_length() {
        let result = pool(&[1.0, 2.0], &[1, 2, 1], &[1], Pooling::Mean);
        assert!(matches!(result, Err(Error::Model(_))));
    }

    #[test]
    fn pooled_row_refuses_data_shorter_than_its_mask() {
        let result = pooled_row(&[1.0], &[1, 1], 0, 2, 1);
        assert!(matches!(result, Err(Error::Model(_))));
        let missing_mask = pooled_row(&[1.0, 2.0], &[1], 0, 2, 1);
        assert!(matches!(missing_mask, Err(Error::Model(_))));
    }

    #[test]
    fn load_error_says_the_model_could_not_be_loaded() {
        let text = load_err("file not found").to_string();
        assert_eq!(text, "the model could not be loaded: file not found");
    }
}
