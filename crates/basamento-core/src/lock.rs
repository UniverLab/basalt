//! The sync lock: one process at a time changes the index of a collection.

use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::init::INDEX_DIR;

/// File name of the lock inside `.basamento/`.
pub const LOCK_FILE: &str = "sync.lock";

/// File name of the watcher's lock inside `.basamento/`: held while a watcher covers a collection.
pub const WATCH_FILE: &str = "watch.lock";

/// How often a waiting process asks again.
const POLL: Duration = Duration::from_millis(100);

/// Held while a sync runs. The operating system releases it when the file is closed,
/// including when the process dies, so a killed sync never leaves it stuck.
#[derive(Debug)]
pub struct SyncLock {
    _file: File,
}

impl SyncLock {
    /// Takes the lock, waiting up to `wait` for another process to let go.
    /// Returns `None` when the collection stayed busy for the whole wait.
    pub fn acquire(root: &Path, wait: Duration) -> Result<Option<Self>> {
        Self::acquire_in(&root.join(INDEX_DIR), wait)
    }

    /// Like [`SyncLock::acquire`], for the lock kept in the state folder `dir`.
    pub fn acquire_in(dir: &Path, wait: Duration) -> Result<Option<Self>> {
        lock_file(dir, LOCK_FILE, wait).map(|file| file.map(|file| Self { _file: file }))
    }
}

/// Held by a watcher for as long as it covers a collection. Only one watcher covers a
/// collection at a time; like [`SyncLock`], the operating system releases it with the process.
#[derive(Debug)]
pub struct WatchLock {
    _file: File,
}

impl WatchLock {
    /// Takes the watcher's lock of the collection at `root` without waiting. `None` means
    /// another watcher already covers it.
    pub fn try_acquire(root: &Path) -> Result<Option<Self>> {
        lock_file(&root.join(INDEX_DIR), WATCH_FILE, Duration::ZERO)
            .map(|file| file.map(|file| Self { _file: file }))
    }

    /// Whether a watcher holds the lock now, without creating the lock file. `status` uses
    /// this so it stays read-only.
    pub fn held(root: &Path) -> Result<bool> {
        let path = root.join(INDEX_DIR).join(WATCH_FILE);
        let file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(source) => return Err(Error::Io { path, source }),
        };
        match file.try_lock() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(source)) => Err(Error::Io { path, source }),
        }
    }
}

/// Opens (creating it) the lock file `name` in `dir` and takes it, waiting up to `wait`.
fn lock_file(dir: &Path, name: &str, wait: Duration) -> Result<Option<File>> {
    fs::create_dir_all(dir).map_err(|source| Error::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let path = dir.join(name);
    let file = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => thread::sleep(POLL),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(source)) => return Err(Error::Io { path, source }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_watch_lock_is_refused_while_the_first_is_held() {
        let dir = tempfile::tempdir().expect("temp dir");
        let first = WatchLock::try_acquire(dir.path()).expect("io");
        assert!(first.is_some(), "the first watcher takes the lock");
        let second = WatchLock::try_acquire(dir.path()).expect("io");
        assert!(second.is_none(), "a second watcher must not take it");
        drop(first);
        let third = WatchLock::try_acquire(dir.path()).expect("io");
        assert!(third.is_some(), "the lock is free once the watcher is gone");
    }

    #[test]
    fn checking_for_a_watcher_does_not_create_the_lock_file() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(!WatchLock::held(dir.path()).expect("io"));
        assert!(!dir.path().join(INDEX_DIR).exists());
    }

    #[test]
    fn a_sync_lock_is_independent_of_the_watch_lock() {
        let dir = tempfile::tempdir().expect("temp dir");
        let _watch = WatchLock::try_acquire(dir.path())
            .expect("io")
            .expect("held");
        let sync = SyncLock::acquire(dir.path(), Duration::ZERO).expect("io");
        assert!(
            sync.is_some(),
            "a sync is not blocked by the watcher's lock"
        );
    }
}
