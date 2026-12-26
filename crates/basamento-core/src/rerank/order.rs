//! The final order after the second pass: by the model's score, highest first. Scores are
//! compared rounded to four decimals, so tiny float noise cannot reorder results; a tie keeps
//! the previous place.

use crate::contract::Rerank;
use crate::query::Hit;

/// Decimal places the scores are compared at.
const DECIMALS: f64 = 10_000.0;

/// A hit with its second-pass score and the place it had before.
struct Placed {
    hit: Hit,
    score: f64,
    previous: usize,
}

/// Orders `scored` (each hit with its score, in the previous order) by score, then by previous
/// place, and keeps the first `limit`. Each kept hit gets its [`Rerank`].
#[must_use]
pub fn reorder(scored: Vec<(Hit, f64)>, limit: usize) -> Vec<Hit> {
    let mut placed: Vec<Placed> = scored
        .into_iter()
        .enumerate()
        .map(|(index, (hit, score))| Placed {
            hit,
            score,
            previous: index + 1,
        })
        .collect();
    placed.sort_by(|a, b| {
        rounded(b.score)
            .total_cmp(&rounded(a.score))
            .then(a.previous.cmp(&b.previous))
    });
    placed
        .into_iter()
        .take(limit)
        .map(
            |Placed {
                 mut hit,
                 score,
                 previous,
             }| {
                hit.rerank = Some(Rerank { score, previous });
                hit
            },
        )
        .collect()
}

/// The score rounded to four decimal places, used only for comparing.
fn rounded(score: f64) -> f64 {
    (score * DECIMALS).round() / DECIMALS
}

#[cfg(test)]
mod tests {
    use super::reorder;
    use crate::chunk::Passage;
    use crate::contract::{Entry, Ranks};
    use crate::query::{Hit, Mode};

    fn hit(file: &str) -> Hit {
        Hit {
            entry: Entry {
                file: file.to_owned(),
                passage: Passage {
                    heading_path: String::new(),
                    start_line: 1,
                    end_line: 1,
                    text: file.to_owned(),
                    page_start: None,
                    page_end: None,
                },
                context: String::new(),
            },
            found_by: Mode::Hybrid,
            ranks: Ranks {
                words: Some(1),
                meaning: None,
            },
            score: 0.0,
            matched: Vec::new(),
            rerank: None,
        }
    }

    fn files(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.entry.file.as_str()).collect()
    }

    #[test]
    fn a_higher_score_comes_first_and_keeps_its_previous_place() {
        let scored = vec![(hit("a"), 0.1), (hit("b"), 0.9), (hit("c"), 0.5)];
        let ordered = reorder(scored, 10);
        assert_eq!(files(&ordered), ["b", "c", "a"]);
        assert_eq!(ordered[0].rerank.map(|r| r.previous), Some(2));
        assert_eq!(ordered[2].rerank.map(|r| r.previous), Some(1));
    }

    #[test]
    fn ties_keep_the_previous_order() {
        let scored = vec![(hit("a"), 0.5), (hit("b"), 0.5), (hit("c"), 0.5)];
        assert_eq!(files(&reorder(scored, 10)), ["a", "b", "c"]);
    }

    #[test]
    fn scores_equal_to_four_decimals_are_a_tie() {
        let scored = vec![(hit("a"), 0.30001), (hit("b"), 0.30004)];
        assert_eq!(files(&reorder(scored, 10)), ["a", "b"]);
    }

    #[test]
    fn only_the_limit_is_kept() {
        let scored = vec![(hit("a"), 0.1), (hit("b"), 0.9), (hit("c"), 0.5)];
        assert_eq!(files(&reorder(scored, 2)), ["b", "c"]);
    }
}
