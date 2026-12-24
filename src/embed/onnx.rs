//! The real embedder: the e5 model run through ONNX Runtime on the CPU.

use std::path::Path;

use ort::session::Session;
use ort::value::Tensor;
use tokenizers::{PaddingParams, Tokenizer, TruncationParams};

use super::{prefixed, Embedder, Kind, DIMENSIONS, MODEL_ID};
use crate::error::{Error, Result};

/// Passages per inference call; bounds memory on large folders.
const BATCH: usize = 16;

/// Longest input the e5 model accepts, in tokens.
const MAX_TOKENS: usize = 512;

/// The e5 model with its tokenizer.
pub struct OnnxEmbedder {
    session: Session,
    tokenizer: Tokenizer,
    token_type_ids: bool,
}

impl OnnxEmbedder {
    /// Loads the model and tokenizer files. ONNX Runtime must already be loaded.
    pub fn new(model: &Path, tokenizer: &Path) -> Result<Self> {
        let builder = Session::builder().map_err(load_err)?;
        let mut builder = builder.with_intra_threads(4).map_err(load_err)?;
        let session = builder.commit_from_file(model).map_err(load_err)?;
        let token_type_ids = session
            .inputs()
            .iter()
            .any(|input| input.name() == "token_type_ids");
        let mut tokenizer = Tokenizer::from_file(tokenizer)
            .map_err(|err| Error::Model(format!("the tokenizer could not be loaded: {err}")))?;
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: MAX_TOKENS,
                ..Default::default()
            }))
            .map_err(|err| Error::Model(err.to_string()))?;
        tokenizer.with_padding(Some(PaddingParams::default()));
        Ok(Self {
            session,
            tokenizer,
            token_type_ids,
        })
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
        let (out_shape, data) = outputs[0].try_extract_tensor::<f32>().map_err(run_err)?;
        let dims = out_shape.iter().map(|&d| d as usize).collect::<Vec<_>>();
        pool(data, &dims, &mask)
    }
}

impl Embedder for OnnxEmbedder {
    fn model_id(&self) -> &str {
        MODEL_ID
    }

    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(BATCH) {
            let prefixed_chunk: Vec<String> = chunk
                .iter()
                .map(|text| prefixed(Kind::Passage, text))
                .collect();
            vectors.extend(self.run_batch(&prefixed_chunk)?);
        }
        Ok(vectors)
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        let mut vectors = self.run_batch(&[prefixed(Kind::Query, text)])?;
        vectors
            .pop()
            .ok_or_else(|| Error::Model("the model returned no vector for the query".to_owned()))
    }
}

fn load_err(err: impl std::fmt::Display) -> Error {
    Error::Model(format!("the model could not be loaded: {err}"))
}

/// Mean-pools token states over the attention mask, then L2-normalises each row.
///
/// `data` is laid out as `[batch, tokens, dims]`, `mask` as `[batch, tokens]`.
pub fn pool(data: &[f32], dims: &[usize], mask: &[i64]) -> Result<Vec<Vec<f32>>> {
    let [batch, tokens, width] = match dims {
        [b, t, w] => [*b, *t, *w],
        _ => return Err(Error::Model(format!("unexpected output shape {dims:?}"))),
    };
    if data.len() != batch * tokens * width || mask.len() != batch * tokens {
        return Err(Error::Model(
            "the model output does not match its input".to_owned(),
        ));
    }
    Ok((0..batch)
        .map(|b| {
            let mut sum = vec![0.0_f32; width];
            let mut count = 0.0_f32;
            for t in 0..tokens {
                if mask[b * tokens + t] == 0 {
                    continue;
                }
                count += 1.0;
                let row = &data[(b * tokens + t) * width..(b * tokens + t + 1) * width];
                sum.iter_mut().zip(row).for_each(|(s, v)| *s += v);
            }
            let count = count.max(1.0);
            sum.iter_mut().for_each(|s| *s /= count);
            let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
            if norm > 0.0 {
                sum.iter_mut().for_each(|v| *v /= norm);
            }
            sum
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pooling_averages_unmasked_tokens_and_normalises() {
        // One batch, two tokens, two dims; the second token is padding.
        let data = [3.0, 0.0, 9.0, 9.0];
        let vectors = pool(&data, &[1, 2, 2], &[1, 0]).unwrap();
        assert_eq!(vectors.len(), 1);
        assert!((vectors[0][0] - 1.0).abs() < 1e-6);
        assert!(vectors[0][1].abs() < 1e-6);
    }

    #[test]
    fn pooling_rejects_a_shape_that_does_not_match() {
        assert!(pool(&[1.0, 2.0], &[1, 2, 2], &[1, 1]).is_err());
        assert!(pool(&[1.0], &[1, 1], &[1]).is_err());
    }
}
