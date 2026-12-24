//! Reciprocal rank fusion: merges ranked lists into one ranking.

use std::collections::HashMap;

/// Constant of the RRF formula; 60 is the value from the original paper.
pub const RRF_K: f64 = 60.0;

/// One fused result: the item's id and its fused score (higher is better).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fused {
    pub id: i64,
    pub score: f64,
}

/// Fuses ranked lists (best first). Each list adds `1 / (k + rank)` for every item,
/// rank counted from 1. Ties keep the smaller id first, so the result is stable.
#[must_use]
pub fn rrf(lists: &[Vec<i64>], k: f64) -> Vec<Fused> {
    let mut scores: HashMap<i64, f64> = HashMap::new();
    for list in lists {
        for (index, id) in list.iter().enumerate() {
            *scores.entry(*id).or_default() += 1.0 / (k + index as f64 + 1.0);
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
    fn ties_are_broken_by_id() {
        let fused = rrf(&[vec![5], vec![2]], RRF_K);
        assert_eq!(fused[0].id, 2);
    }
}
