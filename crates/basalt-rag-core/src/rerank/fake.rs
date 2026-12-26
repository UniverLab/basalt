//! A second pass for tests: it scores a passage by how many question words it contains, and
//! records every passage it was asked to read. No model is loaded.

use std::sync::Mutex;

use super::Reranker;
use crate::error::Result;

/// Counts question words in each passage; keeps the passages it was given.
#[derive(Debug, Default)]
pub struct FakeReranker {
    seen: Mutex<Vec<String>>,
}

impl FakeReranker {
    #[must_use]
    /// Creates the fake reranker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every passage scored so far, in the order they were read.
    pub fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .map(|seen| seen.clone())
            .unwrap_or_default()
    }
}

impl Reranker for FakeReranker {
    fn score(&self, question: &str, passages: &[&str]) -> Result<Vec<f32>> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.extend(passages.iter().map(|text| (*text).to_owned()));
        }
        let words: Vec<String> = question.split_whitespace().map(str::to_lowercase).collect();
        Ok(passages
            .iter()
            .map(|passage| {
                let lower = passage.to_lowercase();
                let hits = words
                    .iter()
                    .filter(|word| lower.contains(word.as_str()))
                    .count();
                u16::try_from(hits).map_or(f32::MAX, f32::from)
            })
            .collect())
    }
}
