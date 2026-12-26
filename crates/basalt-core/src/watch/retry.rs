//! Waits between tries of a failed collection: 1, 2, 4, 8, 16 and 32 minutes, then every
//! 60 minutes without end. Pure: no clock is read here.

use std::time::Duration;

/// Waits in minutes, in order, for the first failures.
const STEPS_MINUTES: [u64; 6] = [1, 2, 4, 8, 16, 32];

/// The wait once the steps are used up.
const CAP_MINUTES: u64 = 60;

/// Counts the failures of one collection in a row.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    failures: usize,
}

impl Backoff {
    /// Records a failure and returns how long to wait before the next try.
    pub fn failed(&mut self) -> Duration {
        let minutes = STEPS_MINUTES
            .get(self.failures)
            .copied()
            .unwrap_or(CAP_MINUTES);
        self.failures = self.failures.saturating_add(1);
        Duration::from_secs(minutes * 60)
    }

    /// Forgets the failures: a success, or a new change, starts again from one minute.
    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minutes(wait: Duration) -> u64 {
        wait.as_secs() / 60
    }

    #[test]
    fn the_waits_double_then_settle_at_one_hour() {
        let mut backoff = Backoff::default();
        let waits: Vec<u64> = (0..9).map(|_| minutes(backoff.failed())).collect();
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn a_reset_starts_again_from_one_minute() {
        let mut backoff = Backoff::default();
        backoff.failed();
        backoff.failed();
        backoff.failed();
        backoff.reset();
        assert_eq!(minutes(backoff.failed()), 1);
        assert_eq!(minutes(backoff.failed()), 2);
    }
}
