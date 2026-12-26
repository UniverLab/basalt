//! `retrieve`: the hybrid retriever. It runs the word and meaning searches a mode needs,
//! and fuses their ranked lists with reciprocal rank fusion. Fusion lives only here. With a
//! second pass on, the best candidates are read again by a cross-encoder and reordered.

use std::collections::HashMap;

use crate::chunk::Passage;
use crate::contract::{Found, Location, Retriever, Store, WordRule};
use crate::error::{Error, Result};
use crate::filter::Filter;
use crate::fuse::{rrf, rrf_weighted, RRF_K};
use crate::query::{Hit, Mode, Ranks};
use crate::rerank::{order, Reranker};

/// How many passages each search contributes to the fused ranking.
pub const CANDIDATES: usize = 50;

/// The weight of meaning in hybrid search when `basamento.toml` does not set `alpha`.
pub const DEFAULT_ALPHA: f64 = 0.5;

/// The second pass: how many of the fused results the reranker reads, and the reranker.
#[derive(Clone, Copy)]
pub struct Second<'a> {
    /// Reranker that reorders the candidates.
    pub reranker: &'a dyn Reranker,
    /// How many candidates to rerank.
    pub candidates: usize,
}

/// Ranks passages by words, by meaning, or by both fused with reciprocal rank fusion.
/// `alpha` is the weight of meaning in hybrid search; words get `1 - alpha`. At 0.5 the
/// two weigh the same, which is plain reciprocal rank fusion.
#[derive(Clone, Copy)]
pub struct HybridRetriever<'a> {
    /// Weight of words against meaning, between 0 and 1.
    pub alpha: f64,
    /// Reranking step, if the config sets one.
    pub rerank: Option<Second<'a>>,
}

impl Default for HybridRetriever<'_> {
    fn default() -> Self {
        Self {
            alpha: DEFAULT_ALPHA,
            rerank: None,
        }
    }
}

impl Retriever for HybridRetriever<'_> {
    fn retrieve(
        &self,
        store: &dyn Store,
        text: &str,
        vector: Option<&[f32]>,
        mode: Mode,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<Hit>> {
        // The second pass may read more results than the default pool holds, so the pool grows
        // to what it reads; without it the pool is the default.
        let pool = self
            .rerank
            .map_or(CANDIDATES, |second| second.candidates.max(CANDIDATES));
        // Hybrid search reads the words loosely: a passage with some of them is a candidate.
        // `words` mode keeps the strict form, where a passage must hold every word.
        let rule = if mode == Mode::Hybrid {
            WordRule::AnyWord
        } else {
            WordRule::EveryWord
        };
        let words = if mode == Mode::Meaning {
            Vec::new()
        } else {
            store.search_words(text, rule, filter, pool)?
        };
        let meaning = if mode == Mode::Words {
            Vec::new()
        } else {
            let vector = vector.ok_or_else(|| {
                Error::Model(
                    "this search needs the embedding model, which was not loaded".to_owned(),
                )
            })?;
            store.search_vector(vector, filter, pool)?
        };
        let fused = match mode {
            Mode::Words => rrf(std::slice::from_ref(&words), RRF_K),
            Mode::Meaning => rrf(std::slice::from_ref(&meaning), RRF_K),
            Mode::Hybrid => rrf_weighted(
                &[
                    (2.0 * self.alpha, meaning.as_slice()),
                    (2.0 * (1.0 - self.alpha), words.as_slice()),
                ],
                RRF_K,
            ),
        };
        let stage_limit = self.rerank.map_or(limit, |second| second.candidates);
        let pairs = results(store, &fused, mode, &words, &meaning, stage_limit)?;
        match self.rerank {
            None => Ok(pairs.into_iter().map(|(hit, _)| hit).collect()),
            Some(second) => rescore(second, text, pairs, limit),
        }
    }
}

/// Reads the candidates again with the second pass and keeps the best `limit`.
fn rescore(
    second: Second<'_>,
    question: &str,
    pairs: Vec<(Hit, String)>,
    limit: usize,
) -> Result<Vec<Hit>> {
    let scores = {
        let texts: Vec<&str> = pairs.iter().map(|(_, text)| text.as_str()).collect();
        second.reranker.score(question, &texts)?
    };
    if scores.len() != pairs.len() {
        return Err(Error::Model(
            "the reranker did not score every passage".to_owned(),
        ));
    }
    let scored = pairs
        .into_iter()
        .zip(scores)
        .map(|((hit, _), score)| (hit, f64::from(score)))
        .collect();
    Ok(order::reorder(scored, limit))
}

/// The hits for the fused ranking: passages grouped by parent (a passage with no parent stands
/// alone), at most `limit` of them. A parent's hit is the parent, with the places of the
/// passages that found it in `matched`. Each hit comes with the text of its best passage, the
/// text the second pass reads.
fn results(
    store: &dyn Store,
    fused: &[crate::fuse::Fused],
    mode: Mode,
    words: &[i64],
    meaning: &[i64],
    limit: usize,
) -> Result<Vec<(Hit, String)>> {
    let ranked: Vec<(i64, Option<i64>)> = fused
        .iter()
        .map(|f| f.id)
        .zip(store.parent_ids(&fused.iter().map(|f| f.id).collect::<Vec<_>>())?)
        .collect();
    let groups = first_per_parent(&ranked, limit);
    let member_ids: Vec<i64> = groups
        .iter()
        .flat_map(|g| g.members.iter().copied())
        .collect();
    let found: HashMap<i64, Found> = store
        .passages(&member_ids)?
        .into_iter()
        .map(|found| (found.id, found))
        .collect();
    let mut hits = Vec::with_capacity(groups.len());
    for group in &groups {
        let Some(&best) = group.members.first() else {
            continue;
        };
        let Some(own) = found.get(&best) else {
            continue;
        };
        let score = fused.iter().find(|f| f.id == best).map_or(0.0, |f| f.score);
        let ranks = Ranks {
            words: rank_of(words, best),
            meaning: rank_of(meaning, best),
        };
        let (entry, matched) = match group.parent {
            Some(parent) => {
                let entry = store
                    .parents(&[parent])?
                    .into_iter()
                    .next()
                    .ok_or_else(|| {
                        Error::Internal(format!("passage points at missing parent {parent}"))
                    })?
                    .entry;
                let matched = group
                    .members
                    .iter()
                    .filter_map(|id| found.get(id))
                    .map(|found| locate(&found.entry.passage))
                    .collect();
                (entry, matched)
            }
            None => (own.entry.clone(), Vec::new()),
        };
        let text = own.entry.passage.text.clone();
        let hit = Hit {
            entry,
            found_by: found_by(mode, ranks),
            ranks,
            score,
            matched,
            rerank: None,
        };
        hits.push((hit, text));
    }
    Ok(hits)
}

/// Where a passage sits in its file.
fn locate(passage: &Passage) -> Location {
    Location {
        start_line: passage.start_line,
        end_line: passage.end_line,
        page_start: passage.page_start,
        page_end: passage.page_end,
    }
}

/// A result of a query: a parent, or a passage with no parent. `members` are the passages that
/// found it, best first; the first one is the best.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Group {
    pub(crate) parent: Option<i64>,
    pub(crate) members: Vec<i64>,
}

/// Groups ranked passages by parent, best first. `ranked` holds each passage id with its
/// parent, best first. A group takes the place of its best passage, and the passages of one
/// parent give one group. A passage with no parent is a group of its own. At most `limit` groups.
#[must_use]
pub(crate) fn first_per_parent(ranked: &[(i64, Option<i64>)], limit: usize) -> Vec<Group> {
    #[derive(PartialEq, Eq, Hash)]
    enum Key {
        Parent(i64),
        Passage(i64),
    }
    let mut index: HashMap<Key, usize> = HashMap::new();
    let mut groups: Vec<Group> = Vec::new();
    for &(id, parent) in ranked {
        let key = match parent {
            Some(parent) => Key::Parent(parent),
            None => Key::Passage(id),
        };
        if let Some(group) = index.get(&key).and_then(|&slot| groups.get_mut(slot)) {
            group.members.push(id);
        } else if groups.len() < limit {
            index.insert(key, groups.len());
            groups.push(Group {
                parent,
                members: vec![id],
            });
        }
    }
    groups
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

#[cfg(test)]
mod tests {
    use super::{first_per_parent, Group};

    fn group(parent: Option<i64>, members: &[i64]) -> Group {
        Group {
            parent,
            members: members.to_vec(),
        }
    }

    #[test]
    fn passages_of_one_parent_give_one_group_placed_by_the_best() {
        let ranked = [(10, Some(1)), (11, Some(2)), (12, Some(1))];
        assert_eq!(
            first_per_parent(&ranked, 10),
            vec![group(Some(1), &[10, 12]), group(Some(2), &[11])]
        );
    }

    #[test]
    fn the_limit_counts_parents_not_passages() {
        let ranked = [(10, Some(1)), (11, Some(1)), (12, Some(2)), (13, Some(3))];
        assert_eq!(
            first_per_parent(&ranked, 2),
            vec![group(Some(1), &[10, 11]), group(Some(2), &[12])]
        );
    }

    #[test]
    fn a_limit_of_zero_gives_nothing() {
        assert!(first_per_parent(&[(10, Some(1))], 0).is_empty());
    }

    #[test]
    fn passages_without_a_parent_stand_alone() {
        let ranked = [(10, None), (11, None), (12, None)];
        assert_eq!(
            first_per_parent(&ranked, 2),
            vec![group(None, &[10]), group(None, &[11])]
        );
    }

    #[test]
    fn a_parent_and_a_passage_with_the_same_number_do_not_merge() {
        let ranked = [(1, Some(1)), (1, None)];
        assert_eq!(
            first_per_parent(&ranked, 10),
            vec![group(Some(1), &[1]), group(None, &[1])]
        );
    }
}
