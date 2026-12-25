//! `retrieve`: the hybrid retriever. It runs the word and meaning searches a mode needs,
//! and fuses their ranked lists with reciprocal rank fusion. Fusion lives only here.

use crate::contract::{Retriever, Store};
use crate::error::{Error, Result};
use crate::fuse::{rrf, rrf_weighted, RRF_K};
use crate::query::{Hit, Mode, Ranks};

/// How many passages each search contributes to the fused ranking.
pub const CANDIDATES: usize = 50;

/// The weight of meaning in hybrid search when `basalt.toml` does not set `alpha`.
pub const DEFAULT_ALPHA: f64 = 0.5;

/// Ranks passages by words, by meaning, or by both fused with reciprocal rank fusion.
/// `alpha` is the weight of meaning in hybrid search; words get `1 - alpha`. At 0.5 the
/// two weigh the same, which is plain reciprocal rank fusion.
#[derive(Debug, Clone, Copy)]
pub struct HybridRetriever {
    pub alpha: f64,
}

impl Default for HybridRetriever {
    fn default() -> Self {
        Self {
            alpha: DEFAULT_ALPHA,
        }
    }
}

impl Retriever for HybridRetriever {
    fn retrieve(
        &self,
        store: &dyn Store,
        text: &str,
        vector: Option<&[f32]>,
        mode: Mode,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        let words = if mode == Mode::Meaning {
            Vec::new()
        } else {
            store.search_words(text, CANDIDATES)?
        };
        let meaning = if mode == Mode::Words {
            Vec::new()
        } else {
            let vector = vector.ok_or_else(|| {
                Error::Model(
                    "this search needs the embedding model, which was not loaded".to_owned(),
                )
            })?;
            store.search_vector(vector, CANDIDATES)?
        };
        let fused: Vec<_> = match mode {
            Mode::Words => rrf(std::slice::from_ref(&words), RRF_K),
            Mode::Meaning => rrf(std::slice::from_ref(&meaning), RRF_K),
            Mode::Hybrid => rrf_weighted(
                &[
                    (2.0 * self.alpha, meaning.as_slice()),
                    (2.0 * (1.0 - self.alpha), words.as_slice()),
                ],
                RRF_K,
            ),
        }
        .into_iter()
        .take(limit)
        .collect();
        let ids: Vec<i64> = fused.iter().map(|f| f.id).collect();
        let found = store.passages(&ids)?;
        Ok(found
            .into_iter()
            .zip(&fused)
            .map(|(found, fused)| {
                let ranks = Ranks {
                    words: rank_of(&words, found.id),
                    meaning: rank_of(&meaning, found.id),
                };
                Hit {
                    entry: found.entry,
                    found_by: found_by(mode, ranks),
                    ranks,
                    score: fused.score,
                }
            })
            .collect())
    }
}

pub(crate) fn rank_of(list: &[i64], id: i64) -> Option<usize> {
    list.iter().position(|item| *item == id).map(|p| p + 1)
}

pub(crate) fn found_by(mode: Mode, ranks: Ranks) -> Mode {
    match mode {
        Mode::Hybrid => match (ranks.words, ranks.meaning) {
            (Some(_), Some(_)) => Mode::Hybrid,
            (None, _) => Mode::Meaning,
            _ => Mode::Words,
        },
        other => other,
    }
}
