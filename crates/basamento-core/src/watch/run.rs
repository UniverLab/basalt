//! The loop of one watched collection: a full sync at the start, then file events wake it and
//! the existing sync decides what changed. Updates run after a quiet burst, on a periodic
//! sweep, and again after a failure, with the waits of [`Backoff`]. The model is loaded when a
//! passage first needs it and released after a period without one. When the system cannot
//! deliver events, the collection is only checked by time.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use notify::{Event, EventKind};

use super::group::Grouping;
use super::lazy::{Lazy, Loader};
use super::retry::Backoff;
use super::{excluded_by, Ended, Synced};
use crate::config;
use crate::error::Result;
use crate::pipeline;
use crate::sync::{self, SyncReport};

/// Time between full checks, whatever the events said.
pub const SWEEP: Duration = Duration::from_secs(6 * 60 * 60);

/// Time between checks of a collection the system cannot deliver events for.
pub const POLL: Duration = Duration::from_secs(60);

/// Time without a vector after which the model is released.
pub const IDLE_RELEASE: Duration = Duration::from_secs(5 * 60);

/// The longest sleep, so a stop request is seen within a second.
const STOP_CHECK: Duration = Duration::from_secs(1);

/// Whether an event can change the folder's files: Basamento's own state folder is ignored,
/// because the sync writes there, and read-only access is ignored.
#[must_use]
pub fn relevant(event: &Event) -> bool {
    !matches!(event.kind, EventKind::Access(_))
        && event.paths.iter().any(|path| {
            !path
                .components()
                .any(|part| part.as_os_str() == crate::init::INDEX_DIR)
        })
}

/// One collection being watched. `out` receives each line the watcher prints.
pub struct Watched<'a> {
    /// Folder being watched.
    pub root: &'a Path,
    /// Environment to sync, if the config names several.
    pub env: Option<&'a str>,
    /// Name of the collection.
    pub name: &'a str,
    /// Set by the fleet when the collection is removed from the watch list.
    pub stop: &'a AtomicBool,
    /// Whether the events are unavailable from the start; the collection is then only checked
    /// by time.
    pub polling: bool,
    /// How the model is loaded when a passage needs a vector.
    pub load: Loader,
}

/// The state of a running watcher between events.
struct State {
    grouping: Grouping,
    backoff: Backoff,
    retry_at: Option<Instant>,
    last_sweep: Option<Instant>,
    model: Option<Lazy>,
    polling: bool,
}

impl State {
    fn new(polling: bool, now: Instant) -> Self {
        Self {
            grouping: Grouping::default(),
            backoff: Backoff::default(),
            // The first update is the full sync on starting.
            retry_at: Some(now),
            last_sweep: None,
            model: None,
            polling,
        }
    }
}

impl Watched<'_> {
    /// Runs until the collection is stopped, left out of the watch, or its events end (then it
    /// goes on by time). Every update prints one line.
    pub fn run(
        &self,
        events: Option<&Receiver<notify::Result<Event>>>,
        out: &mut dyn FnMut(String),
    ) -> Ended {
        let mut state = State::new(self.polling, Instant::now());
        let mut live = events;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return Ended::Stopped;
            }
            if let Some(model) = &state.model {
                model.release_if_idle(IDLE_RELEASE);
            }
            let now = Instant::now();
            if self.due(&state, now).is_some_and(|due| now >= due) {
                if let Some(ended) = self.update(&mut state, out) {
                    return ended;
                }
                continue;
            }
            let timeout = self.wait(&state, now).min(STOP_CHECK);
            let received = match live {
                Some(rx) => rx.recv_timeout(timeout),
                None => {
                    thread::sleep(timeout);
                    Err(RecvTimeoutError::Timeout)
                }
            };
            match received {
                Ok(Ok(event)) if relevant(&event) => {
                    state.grouping.note(Instant::now());
                    state.backoff.reset();
                    state.retry_at = None;
                }
                Ok(Ok(_)) | Err(RecvTimeoutError::Timeout) => {}
                Ok(Err(err)) => {
                    self.fall_back(&mut state, &mut live, &err.to_string(), out);
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.fall_back(&mut state, &mut live, "the events stopped", out);
                }
            }
        }
    }

    /// Stops using the events of this collection and checks it by time from now on.
    fn fall_back(
        &self,
        state: &mut State,
        live: &mut Option<&Receiver<notify::Result<Event>>>,
        reason: &str,
        out: &mut dyn FnMut(String),
    ) {
        if !state.polling {
            out(format!(
                "{}: the system stopped reporting changes ({reason}); it is checked every 60 seconds instead",
                self.name
            ));
        }
        state.polling = true;
        *live = None;
    }

    /// The next moment an update is due: a burst, a retry or the sweep. A pending retry is
    /// a failed check, so the sweep does not cut its backoff short.
    fn due(&self, state: &State, now: Instant) -> Option<Instant> {
        let burst = state.grouping.deadline();
        if let Some(retry) = state.retry_at {
            return [burst, Some(retry)].into_iter().flatten().min();
        }
        let sweep = state.last_sweep.unwrap_or(now) + sweep_every(state);
        [burst, Some(sweep)].into_iter().flatten().min()
    }

    /// How long to sleep before something may be due, at most one stop check.
    fn wait(&self, state: &State, now: Instant) -> Duration {
        self.due(state, now)
            .map_or(STOP_CHECK, |due| due.saturating_duration_since(now))
            .max(Duration::from_millis(1))
    }

    /// Runs one sync and prints its line, or schedules the next try after a failure. Returns
    /// how the watch ends when the collection is no longer watched.
    fn update(&self, state: &mut State, out: &mut dyn FnMut(String)) -> Option<Ended> {
        let started = Instant::now();
        state.grouping.clear();
        state.retry_at = None;
        state.last_sweep = Some(started);
        match self.sync(state) {
            Ok(Synced::Excluded(message)) => return Some(Ended::Excluded(message)),
            Ok(Synced::Report(report)) => {
                state.backoff.reset();
                out(format_update(self.name, &report, started.elapsed()));
            }
            Err(err) => {
                let wait = state.backoff.failed();
                state.retry_at = Some(started + wait);
                out(format!(
                    "{}: update failed: {err}; trying again in {} min",
                    self.name,
                    wait.as_secs() / 60
                ));
            }
        }
        None
    }

    /// The sync itself. A manual sync holding the lock is waited for without limit.
    fn sync(&self, state: &mut State) -> Result<Synced> {
        let config = config::load_env(self.root, self.env)?;
        if let Some(message) = excluded_by(&config) {
            return Ok(Synced::Excluded(message));
        }
        let model = match state.model.take() {
            Some(model) if model.matches(&config.embed) => model,
            _ => Lazy::new(self.root, &config.embed, self.load),
        };
        let model = state.model.insert(model);
        let runner = pipeline::pdf_runner()?;
        loop {
            match sync::sync_with_runner_in(self.root, self.env, model, &mut |_| {}, &runner) {
                Err(crate::Error::Busy) => thread::sleep(Duration::from_secs(1)),
                other => return other.map(Synced::Report),
            }
        }
    }
}

/// Time between checks for the watcher in use: events, or the time-only check.
fn sweep_every(state: &State) -> Duration {
    if state.polling {
        POLL
    } else {
        SWEEP
    }
}

/// The line an update prints: files added, changed and removed, passages embedded, the time.
#[must_use]
pub fn format_update(name: &str, report: &SyncReport, took: Duration) -> String {
    format!(
        "{name}: +{} ~{} -{}, {} embedded, {:.1} s",
        report.added,
        report.changed.saturating_sub(report.added),
        report.removed,
        report.embedded,
        took.as_secs_f64()
    )
}

/// The loader the production watcher uses: the configured model from the Basamento home.
pub fn production_loader(
    root: &Path,
    embed: &config::Embed,
) -> Result<Box<dyn crate::embed::Embedder>> {
    // Watching sends nothing to a remote service: its collections are synced by hand.
    if embed.provider != "onnx" {
        return Err(crate::error::Error::Config {
            path: root.join(config::CONFIG_FILE),
            message: "watch keeps only local collections up to date; run `basamento sync` for a remote one".to_owned(),
        });
    }
    pipeline::embedder(root, embed, &mut |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, CreateKind};

    fn watched<'a>(stop: &'a AtomicBool) -> Watched<'a> {
        Watched {
            root: Path::new("/notes"),
            env: None,
            name: "notes",
            stop,
            polling: false,
            load: production_loader,
        }
    }

    fn state_after_a_sweep(now: Instant) -> State {
        State {
            last_sweep: Some(now),
            ..State::new(false, now)
        }
    }

    #[test]
    fn events_in_basamento_state_are_not_relevant() {
        let inside = Event::new(EventKind::Create(CreateKind::File))
            .add_path("/notes/.basamento/index.db".into());
        assert!(!relevant(&inside));
        let note = Event::new(EventKind::Create(CreateKind::File)).add_path("/notes/a.md".into());
        assert!(relevant(&note));
    }

    #[test]
    fn reads_are_not_relevant() {
        let read = Event::new(EventKind::Access(AccessKind::Read)).add_path("/notes/a.md".into());
        assert!(!relevant(&read));
    }

    #[test]
    fn the_first_update_is_due_at_once_so_the_folder_is_synced_on_starting() {
        let stop = AtomicBool::new(false);
        let watched = watched(&stop);
        let now = Instant::now();
        let state = State::new(false, now);
        assert_eq!(watched.due(&state, now), Some(now));
    }

    #[test]
    fn a_burst_is_due_two_seconds_after_its_last_event() {
        let stop = AtomicBool::new(false);
        let watched = watched(&stop);
        let now = Instant::now();
        let mut state = state_after_a_sweep(now);
        state.retry_at = None;
        state.grouping.note(now);
        assert_eq!(
            watched.due(&state, now),
            Some(now + crate::watch::group::QUIET)
        );
    }

    #[test]
    fn with_no_events_the_next_check_is_the_sweep() {
        let stop = AtomicBool::new(false);
        let watched = watched(&stop);
        let now = Instant::now();
        let mut state = state_after_a_sweep(now);
        state.retry_at = None;
        assert_eq!(watched.due(&state, now), Some(now + SWEEP));
    }

    #[test]
    fn without_events_the_collection_is_checked_every_minute() {
        let stop = AtomicBool::new(false);
        let watched = watched(&stop);
        let now = Instant::now();
        let mut state = state_after_a_sweep(now);
        state.retry_at = None;
        state.polling = true;
        assert_eq!(watched.due(&state, now), Some(now + POLL));
    }

    #[test]
    fn a_failed_polling_check_keeps_its_backoff_instead_of_the_minute_sweep() {
        let stop = AtomicBool::new(false);
        let watched = watched(&stop);
        let now = Instant::now();
        let mut state = state_after_a_sweep(now);
        state.polling = true;
        state.retry_at = Some(now + Duration::from_secs(120));
        assert_eq!(watched.due(&state, now), state.retry_at);
    }

    #[test]
    fn the_update_line_names_added_changed_and_removed_files() {
        let report = SyncReport {
            changed: 3,
            added: 2,
            removed: 1,
            embedded: 14,
            ..SyncReport::default()
        };
        let line = format_update("notes", &report, Duration::from_millis(800));
        assert_eq!(line, "notes: +2 ~1 -1, 14 embedded, 0.8 s");
    }

    #[test]
    fn an_update_with_no_changes_still_prints_its_line() {
        let line = format_update("notes", &SyncReport::default(), Duration::ZERO);
        assert_eq!(line, "notes: +0 ~0 -0, 0 embedded, 0.0 s");
    }
}
