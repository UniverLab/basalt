//! Statistics of the matrix: the paired bootstrap that says which combinations tie with the
//! first, and the percentiles of the query times.

/// Seed of the bootstrap: the same questions give the same interval on every run.
pub const SEED: u64 = 42;
/// Resamples of the bootstrap.
pub const RESAMPLES: usize = 10_000;

/// The 95 % percentile interval of the mean of `diffs`, from `resamples` bootstrap samples
/// drawn with `seed`. Zero when there are no differences.
#[must_use]
pub fn paired_interval(diffs: &[f64], seed: u64, resamples: usize) -> (f64, f64) {
    if diffs.is_empty() || resamples == 0 {
        return (0.0, 0.0);
    }
    let mut state = seed;
    let mut means: Vec<f64> = (0..resamples)
        .map(|_| {
            let sum: f64 = (0..diffs.len())
                .map(|_| {
                    let index =
                        usize::try_from(next(&mut state) % as_u64(diffs.len())).unwrap_or(0);
                    diffs.get(index).copied().unwrap_or(0.0)
                })
                .sum();
            sum / as_f64(diffs.len())
        })
        .collect();
    means.sort_by(f64::total_cmp);
    (rank_of(&means, 25), rank_of(&means, 975))
}

/// Whether an interval contains zero: the two sets of answers cannot be told apart.
#[must_use]
pub fn tied(interval: (f64, f64)) -> bool {
    interval.0 <= 0.0 && 0.0 <= interval.1
}

/// The median and the 95th percentile of `times` (nearest rank); None when there are none.
#[must_use]
pub fn percentiles(times: &[f64]) -> Option<(f64, f64)> {
    if times.is_empty() {
        return None;
    }
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    Some((rank_of_len(&sorted, 50), rank_of_len(&sorted, 95)))
}

/// The mean of `values`; 0 when there are none.
#[must_use]
pub fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / as_f64(values.len())
    }
}

/// The value at `permille` thousandths of `sorted` (nearest rank) of a sorted, non-empty slice.
fn rank_of(sorted: &[f64], permille: usize) -> f64 {
    let rank = (permille * sorted.len()).div_ceil(1000).max(1);
    sorted.get(rank - 1).copied().unwrap_or(0.0)
}

/// The value at `percent` of `sorted` by nearest rank, for a sorted, non-empty slice.
fn rank_of_len(sorted: &[f64], percent: usize) -> f64 {
    let rank = (percent * sorted.len()).div_ceil(100).max(1);
    sorted.get(rank - 1).copied().unwrap_or(0.0)
}

/// SplitMix64: a small generator, fixed here so the numbers never change with a crate upgrade.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn as_u64(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

fn as_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_differences_give_a_point_interval_that_is_not_tied() {
        let (lo, hi) = paired_interval(&[0.1; 30], SEED, RESAMPLES);
        assert!((lo - 0.1).abs() < 1e-9 && (hi - 0.1).abs() < 1e-9);
        assert!(!tied((lo, hi)));
    }

    #[test]
    fn zero_differences_are_tied() {
        let interval = paired_interval(&[0.0; 5], SEED, RESAMPLES);
        assert_eq!(interval, (0.0, 0.0));
        assert!(tied(interval));
    }

    #[test]
    fn two_questions_that_disagree_by_hand_give_a_tie() {
        // The mean of two draws from {1, -1} is -1, 0 or 1 with chances 1/4, 1/2 and 1/4, so the
        // 2.5th and 97.5th percentiles are -1 and 1, and the interval holds zero.
        let interval = paired_interval(&[1.0, -1.0], SEED, RESAMPLES);
        assert_eq!(interval, (-1.0, 1.0));
        assert!(tied(interval));
    }

    #[test]
    fn two_questions_that_agree_by_hand_are_not_tied() {
        // The mean of two draws from {0.2, 0.4} is 0.2, 0.3 or 0.4 with chances 1/4, 1/2 and 1/4.
        let interval = paired_interval(&[0.2, 0.4], SEED, RESAMPLES);
        assert_eq!(interval, (0.2, 0.4));
        assert!(!tied(interval));
    }

    #[test]
    fn the_same_seed_gives_the_same_interval() {
        let diffs = [0.2, -0.1, 0.05, 0.3, -0.25, 0.0, 0.1];
        assert_eq!(
            paired_interval(&diffs, SEED, 500),
            paired_interval(&diffs, SEED, 500)
        );
    }

    #[test]
    fn the_median_and_p95_are_nearest_rank() {
        let times: Vec<f64> = (1..=20).map(f64::from).collect();
        assert_eq!(percentiles(&times), Some((10.0, 19.0)));
        assert_eq!(percentiles(&[]), None);
    }
}
