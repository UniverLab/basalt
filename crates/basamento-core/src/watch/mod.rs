//! `watch`: keeps the collections up to date while their files change. File events only
//! wake the watcher; the sync decides what changed. See [`run`] for the loop of one
//! collection, and [`run_fleet`] for the set of collections that follows the registry.

pub mod group;
pub mod lazy;
pub mod limit;
pub mod retry;
pub mod run;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use notify::{Event, RecursiveMode, Watcher};

use crate::config::{self, Config};
use crate::error::Result;
use crate::lock::WatchLock;
use crate::registry::{self, Registry};
use crate::sync::SyncReport;
use lazy::Loader;
use retry::Backoff;
use run::{production_loader, Watched};

/// How long a watcher that found its collection taken waits before it asks again.
pub const BUSY_RETRY: Duration = Duration::from_secs(60);

/// How often the fleet reads the registry and the settings again.
pub const RECONCILE: Duration = Duration::from_secs(2);

/// How long a collection that is left out waits before its settings are read again.
pub const EXCLUDED_CHECK: Duration = Duration::from_secs(5);

/// How one watch of a collection ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// Another watcher covers the collection; this one leaves it alone.
    Busy,
    /// The collection is not watched, with the reason.
    Excluded(String),
    /// The fleet asked this watcher to stop.
    Stopped,
}

/// The result of one sync as the watcher sees it.
pub enum Synced {
    /// The sync ran and produced a report.
    Report(SyncReport),
    /// The folder was left out of the sync, with the reason.
    Excluded(String),
}

/// Why a collection is not watched, if it is not: a remote source, or `watch = false`.
#[must_use]
pub fn excluded_by(config: &Config) -> Option<String> {
    if config.source.kind != "local" {
        Some("has a remote source and is not watched; schedule `basamento sync`".to_owned())
    } else if !config.source.watch {
        Some("left out of watch (watch = false in basamento.toml)".to_owned())
    } else {
        None
    }
}

/// The name and folder of every registered collection, for watching.
#[must_use]
pub fn registered_targets(registry: &Registry) -> Vec<(String, PathBuf)> {
    registry
        .entries()
        .into_iter()
        .map(|(name, path)| (name.to_owned(), path.to_path_buf()))
        .collect()
}

/// Watches the named collections (every registered one when `names` is empty) until the
/// process ends. The registry is read again every few seconds: a collection added to it is
/// watched, one removed from it or left out is stopped, and a changed folder is followed.
pub fn run_fleet(names: &[String], env: Option<&str>, print: fn(String)) {
    let mut running: BTreeMap<String, Running> = BTreeMap::new();
    loop {
        if let Some(wanted) = wanted(names) {
            running.retain(|name, job| {
                let keep = wanted.get(name) == Some(&job.root);
                if !keep {
                    job.stop.store(true, Ordering::SeqCst);
                }
                keep
            });
            for (name, root) in wanted {
                running
                    .entry(name.clone())
                    .or_insert_with(|| Running::start(name, root, env, print));
            }
        }
        thread::sleep(RECONCILE);
    }
}

/// The collections the fleet should watch now, or `None` when the registry cannot be read
/// this time (the watchers keep going).
fn wanted(names: &[String]) -> Option<BTreeMap<String, PathBuf>> {
    let registry = Registry::load(&registry::default_path().ok()?).ok()?;
    let all: BTreeMap<String, PathBuf> = registered_targets(&registry).into_iter().collect();
    if names.is_empty() {
        Some(all)
    } else {
        Some(
            all.into_iter()
                .filter(|(name, _)| names.contains(name))
                .collect(),
        )
    }
}

/// One watcher thread of the fleet and the folder it watches.
struct Running {
    root: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Running {
    fn start(name: String, root: PathBuf, env: Option<&str>, print: fn(String)) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let job = Self {
            root: root.clone(),
            stop: Arc::clone(&stop),
        };
        let env = env.map(str::to_owned);
        // The thread ends with its collection or the process; its handle is not kept.
        thread::spawn(move || watch_forever(&name, &root, env.as_deref(), &stop, print));
        job
    }
}

/// Keeps one collection watched until it is stopped. A collection another watcher covers is
/// retried each minute; a failure is retried with the waits of [`Backoff`]; a collection that
/// is left out has its settings read again every few seconds.
fn watch_forever(name: &str, root: &Path, env: Option<&str>, stop: &AtomicBool, print: fn(String)) {
    let mut backoff = Backoff::default();
    let mut last_excluded: Option<String> = None;
    while !stop.load(Ordering::SeqCst) {
        let result = watch_collection(root, env, name, stop, production_loader, &mut |line| {
            print(line)
        });
        let wait = match result {
            Ok(Ended::Busy) => BUSY_RETRY,
            Ok(Ended::Excluded(message)) => {
                if last_excluded.as_deref() != Some(message.as_str()) {
                    print(format!("{name}: {message}"));
                    last_excluded = Some(message);
                }
                EXCLUDED_CHECK
            }
            Ok(Ended::Stopped) => return,
            Err(err) => {
                let wait = backoff.failed();
                print(format!(
                    "{name}: cannot watch: {err}; trying again in {} min",
                    wait.as_secs() / 60
                ));
                wait
            }
        };
        sleep_unless_stopped(wait, stop);
    }
}

/// Sleeps for `wait`, returning early when the fleet asks the watcher to stop.
fn sleep_unless_stopped(wait: Duration, stop: &AtomicBool) {
    let mut left = wait;
    while !left.is_zero() && !stop.load(Ordering::SeqCst) {
        let step = left.min(Duration::from_secs(1));
        thread::sleep(step);
        left = left.saturating_sub(step);
    }
}

/// Watches the collection at `root` until it stops or is left out. Returns `Busy` at once when
/// another watcher covers the collection, and leaves it alone.
pub fn watch_collection(
    root: &Path,
    env: Option<&str>,
    name: &str,
    stop: &AtomicBool,
    load: Loader,
    out: &mut dyn FnMut(String),
) -> Result<Ended> {
    let Some(_lock) = WatchLock::try_acquire(root)? else {
        out(format!(
            "{name}: another watcher covers this collection; leaving it alone"
        ));
        return Ok(Ended::Busy);
    };
    let config = config::load_env(root, env)?;
    if let Some(message) = excluded_by(&config) {
        return Ok(Ended::Excluded(message));
    }
    let (events, _watcher, polling) = match start(root) {
        Ok((events, watcher)) => (Some(events), Some(watcher), false),
        Err(message) => {
            out(format!("{name}: {message}"));
            (None, None, true)
        }
    };
    let watched = Watched {
        root,
        env,
        name,
        stop,
        polling,
        load,
    };
    Ok(watched.run(events.as_ref(), out))
}

/// Starts the operating system's watch on `root`, recursively. On failure returns the
/// message to print: the limit with its fix, or the system's own reason.
fn start(
    root: &Path,
) -> std::result::Result<(Receiver<notify::Result<Event>>, notify::RecommendedWatcher), String> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx).map_err(|err| describe(&err))?;
    watcher
        .watch(root, RecursiveMode::Recursive)
        .map_err(|err| describe(&err))?;
    Ok((rx, watcher))
}

/// The message for a failed watch: over the system limit, the limit and its fix.
fn describe(err: &notify::Error) -> String {
    if matches!(err.kind, notify::ErrorKind::MaxFilesWatch) {
        if let Some(current) = limit::current() {
            return limit::limit_message(current);
        }
    }
    limit::fallback_message(&err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_source_is_watched_unless_disabled() {
        let mut config = Config::default();
        assert!(excluded_by(&config).is_none());
        config.source.watch = false;
        assert!(excluded_by(&config)
            .expect("excluded")
            .contains("watch = false"));
    }

    #[test]
    fn a_remote_source_is_not_watched() {
        let mut config = Config::default();
        config.source.kind = "remote".to_owned();
        assert!(excluded_by(&config)
            .expect("excluded")
            .contains("schedule `basamento sync`"));
    }
}
