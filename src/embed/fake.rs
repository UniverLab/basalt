//! A deterministic stand-in for the real model, used by tests in CI.
//!
//! Vectors come from a hash of the text, so the same text always gets the same
//! vector and a query equal to a passage ranks that passage first.

use super::{prefixed, Embedder, Kind, DIMENSIONS, MODEL_ID};
use crate::error::{Error, Result};

/// Fake embedder. Set `fail_after` to make a batch fail, to test interrupted syncs.
pub struct FakeEmbedder {
    model: String,
    calls: usize,
    fail_after: Option<usize>,
}

impl Default for FakeEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeEmbedder {
    /// A fake that claims to be the default model.
    #[must_use]
    pub fn new() -> Self {
        Self::with_model(MODEL_ID)
    }

    /// A fake that claims to be `model`, for testing model changes.
    #[must_use]
    pub fn with_model(model: &str) -> Self {
        Self {
            model: model.to_owned(),
            calls: 0,
            fail_after: None,
        }
    }

    /// Makes every passage batch after the first `calls` ones fail.
    #[must_use]
    pub fn failing_after(mut self, calls: usize) -> Self {
        self.fail_after = Some(calls);
        self
    }
}

impl Embedder for FakeEmbedder {
    fn model_id(&self) -> &str {
        &self.model
    }

    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.calls += 1;
        if self.fail_after.is_some_and(|limit| self.calls > limit) {
            return Err(Error::Model(
                "the fake embedder was told to fail".to_owned(),
            ));
        }
        Ok(texts
            .iter()
            .map(|text| vector_for(&prefixed(Kind::Passage, text)))
            .collect())
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        Ok(vector_for(&prefixed(Kind::Query, text)))
    }

    /// The fake tokenizer splits on white space: one token per word.
    fn count_tokens(&self, text: &str) -> Result<usize> {
        Ok(text.split_whitespace().count())
    }
}

/// Hashes the text (after the prefix) into a unit vector of `DIMENSIONS` values.
fn vector_for(prefixed_text: &str) -> Vec<f32> {
    // The prefix is stripped so a query equal to a passage gets the same vector.
    let body = prefixed_text
        .split_once(": ")
        .map_or(prefixed_text, |(_, rest)| rest);
    let mut values: Vec<f32> = (0..DIMENSIONS)
        .map(|i| {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in body.bytes().chain((i as u64).to_le_bytes()) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            (hash % 2000) as f32 / 1000.0 - 1.0
        })
        .collect();
    let norm = values.iter().map(|v| v * v).sum::<f32>().sqrt();
    if norm > 0.0 {
        values.iter_mut().for_each(|v| *v /= norm);
    }
    values
}
