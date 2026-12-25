//! The sync lock: one process at a time changes the index of a collection.

use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::init::INDEX_DIR;

/// File name of the lock inside `.basalt/`.
pub const LOCK_FILE: &str = "sync.lock";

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
        fs::create_dir_all(dir).map_err(|source| Error::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = dir.join(LOCK_FILE);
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
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(TryLockError::WouldBlock) if started.elapsed() < wait => thread::sleep(POLL),
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(source)) => return Err(Error::Io { path, source }),
            }
        }
    }
}
