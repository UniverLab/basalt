//! Groups a burst of file events into one update. The update starts [`QUIET`] after the
//! last event and at the latest [`MAX_WAIT`] after the first. Pure: the caller passes the
//! times, so it is tested without waiting.

use std::time::{Duration, Instant};

/// Silence needed after the last event before the update starts.
pub const QUIET: Duration = Duration::from_secs(2);

/// Longest a burst may keep the update waiting, counted from its first event.
pub const MAX_WAIT: Duration = Duration::from_secs(30);

/// The events of the burst being collected, if there is one.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Grouping {
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Grouping {
    /// Records an event that happened at `at`.
    pub fn note(&mut self, at: Instant) {
        if self.first.is_none() {
            self.first = Some(at);
        }
        self.last = Some(at);
    }

    /// When the update is due, or `None` when no event is waiting.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        let quiet = last.checked_add(QUIET).unwrap_or(last);
        let longest = first.checked_add(MAX_WAIT).unwrap_or(first);
        Some(quiet.min(longest))
    }

    /// Whether an update is due at `now`.
    #[must_use]
    pub fn ready(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|due| now >= due)
    }

    /// Forgets the burst once its update has started.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_due_without_an_event() {
        let grouping = Grouping::default();
        let now = Instant::now();
        assert_eq!(grouping.deadline(), None);
        assert!(!grouping.ready(now + Duration::from_secs(3600)));
    }

    #[test]
    fn a_single_event_is_due_two_seconds_after_it() {
        let start = Instant::now();
        let mut grouping = Grouping::default();
        grouping.note(start);
        assert!(!grouping.ready(start + Duration::from_millis(1999)));
        assert!(grouping.ready(start + QUIET));
    }

    #[test]
    fn each_event_pushes_the_update_back_by_the_quiet_time() {
        let start = Instant::now();
        let mut grouping = Grouping::default();
        for step in 0..10 {
            grouping.note(start + Duration::from_secs(step));
        }
        // Last event at 9 s: quiet until 11 s, and the burst has not reached 30 s yet.
        assert!(!grouping.ready(start + Duration::from_secs(10)));
        assert!(grouping.ready(start + Duration::from_secs(11)));
    }

    #[test]
    fn a_steady_burst_is_cut_off_thirty_seconds_after_its_first_event() {
        let start = Instant::now();
        let mut grouping = Grouping::default();
        for step in 0..60 {
            grouping.note(start + Duration::from_millis(500 * step));
        }
        // Events keep coming every half second, so only the 30 s limit can fire.
        assert_eq!(grouping.deadline(), Some(start + MAX_WAIT));
        assert!(!grouping.ready(start + Duration::from_millis(29_999)));
        assert!(grouping.ready(start + MAX_WAIT));
    }

    #[test]
    fn clearing_starts_a_new_burst() {
        let start = Instant::now();
        let mut grouping = Grouping::default();
        grouping.note(start);
        grouping.clear();
        assert_eq!(grouping.deadline(), None);
        let later = start + Duration::from_secs(100);
        grouping.note(later);
        assert_eq!(grouping.deadline(), Some(later + QUIET));
    }
}
