//! Reciprocal rank fusion: merges ranked lists into one ranking.

use std::collections::HashMap;

/// Constant of the RRF formula; 60 is the value from the original paper.
pub const RRF_K: f64 = 60.0;

/// One fused result: the item's id and its fused score (higher is better).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fused {
    /// Id of the passage.
    pub id: i64,
    /// Fused score.
    pub score: f64,
}

/// Fuses ranked lists (best first). Each list adds `1 / (k + rank)` for every item,
/// rank counted from 1. Ties keep the smaller id first, so the result is stable.
#[must_use]
pub fn rrf(lists: &[Vec<i64>], k: f64) -> Vec<Fused> {
    let weighted: Vec<(f64, &[i64])> = lists.iter().map(|list| (1.0, list.as_slice())).collect();
    rrf_weighted(&weighted, k)
}

/// Like [`rrf`], but each list counts with its own weight: it adds `weight / (k + rank)`.
/// With every weight at 1 the result is [`rrf`]'s.
#[must_use]
pub fn rrf_weighted(lists: &[(f64, &[i64])], k: f64) -> Vec<Fused> {
    let mut scores: HashMap<i64, f64> = HashMap::new();
    for (weight, list) in lists {
        for (index, id) in list.iter().enumerate() {
            *scores.entry(*id).or_default() += weight / (k + index as f64 + 1.0);
        }
    }
    let mut fused: Vec<Fused> = scores
        .into_iter()
        .map(|(id, score)| Fused { id, score })
        .collect();
    fused.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
    fused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_ranked_high_by_both_lists_comes_first() {
        let fused = rrf(&[vec![1, 2, 3], vec![3, 1]], RRF_K);
        let order: Vec<i64> = fused.iter().map(|f| f.id).collect();
        assert_eq!(order, vec![1, 3, 2]);
    }

    #[test]
    fn a_single_list_keeps_its_order() {
        let fused = rrf(&[vec![7, 4, 9]], RRF_K);
        let order: Vec<i64> = fused.iter().map(|f| f.id).collect();
        assert_eq!(order, vec![7, 4, 9]);
    }

    #[test]
    fn equal_weights_give_the_plain_fusion() {
        let lists = [vec![1, 2, 3], vec![3, 1, 9]];
        let weighted: Vec<(f64, &[i64])> = lists.iter().map(|l| (1.0, l.as_slice())).collect();
        let plain = rrf(&lists, RRF_K);
        let fused = rrf_weighted(&weighted, RRF_K);
        assert_eq!(plain.len(), fused.len());
        for (a, b) in plain.iter().zip(&fused) {
            assert_eq!(a.id, b.id);
            assert!((a.score - b.score).abs() < 1e-12);
        }
    }

    #[test]
    fn a_heavier_list_decides_the_order() {
        let words = [1_i64, 2];
        let meaning = [2_i64, 1];
        let favour_words = rrf_weighted(&[(1.5, &words), (0.5, &meaning)], RRF_K);
        assert_eq!(favour_words[0].id, 1);
        let favour_meaning = rrf_weighted(&[(0.5, &words), (1.5, &meaning)], RRF_K);
        assert_eq!(favour_meaning[0].id, 2);
    }

    #[test]
    fn ties_are_broken_by_id() {
        let fused = rrf(&[vec![5], vec![2]], RRF_K);
        assert_eq!(fused[0].id, 2);
    }
}
