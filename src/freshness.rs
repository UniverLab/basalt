//! Keeps the index fresh before a query answers. A few changed files are synced first;
//! more than [`AUTO_SYNC_LIMIT`] are left for `sync`, and the answer says how many.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use crate::config;
use crate::embed::Embedder;
use crate::error::Result;
use crate::index::{index_path, FileRecord, Index};
use crate::lock::SyncLock;
use crate::scan::{self, Candidate};
use crate::sync::sync_locked;
use crate::Progress;

/// Most changed files a query syncs by itself. More are left for `sync`.
pub const AUTO_SYNC_LIMIT: usize = 20;

/// How long a query waits for a sync that is already running in the collection.
const QUERY_WAIT: Duration = Duration::from_secs(2);

/// What the freshness check did before a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Freshness {
    /// Changed files synced before answering.
    pub synced: usize,
    /// Changed files still not in the index. Zero when the check was skipped.
    pub pending: usize,
    /// Another sync held the collection, so the answer comes from the index as it is.
    pub busy: bool,
}

/// Looks for changed files and, when there are between 1 and [`AUTO_SYNC_LIMIT`] of them,
/// syncs them before the query answers. `load` gives the embedder and is called only when
/// a sync is needed; `no_sync` skips the whole check.
pub fn refresh(
    root: &Path,
    progress: &mut dyn FnMut(Progress),
    no_sync: bool,
    load: impl FnOnce(&mut dyn FnMut(Progress)) -> Result<Box<dyn Embedder>>,
) -> Result<Freshness> {
    if no_sync || !index_path(root).is_file() {
        return Ok(Freshness::default());
    }
    let pending = pending(root)?;
    if pending == 0 || pending > AUTO_SYNC_LIMIT || !model_is_current(root)? {
        return Ok(Freshness {
            pending,
            ..Freshness::default()
        });
    }
    let Some(_lock) = SyncLock::acquire(root, QUERY_WAIT)? else {
        return Ok(Freshness {
            pending,
            busy: true,
            ..Freshness::default()
        });
    };
    let mut embedder = load(progress)?;
    sync_locked(root, embedder.as_mut(), progress)?;
    Ok(Freshness {
        synced: pending,
        ..Freshness::default()
    })
}

/// Files that a sync would change: new, changed by size or time, or no longer present.
/// Only names and metadata are compared, so this reads no file contents.
pub fn pending(root: &Path) -> Result<usize> {
    let config = config::load(root)?;
    let (candidates, _) = scan::scan(root, &config);
    let stored = Index::open_existing(root)?.file_rows()?;
    Ok(count_pending(&candidates, &stored))
}

/// A changed `model` makes a sync embed the whole folder again, which is far more than the
/// files a query may sync; so a query leaves that to `sync`. An index that records no model
/// has never committed a sync, so every file is pending and the limit already applies.
fn model_is_current(root: &Path) -> Result<bool> {
    let configured = config::load(root)?.model;
    let stored = Index::open_existing(root)?.stored_model()?;
    Ok(stored.as_deref().is_none_or(|stored| stored == configured))
}

fn count_pending(candidates: &[Candidate], stored: &[FileRecord]) -> usize {
    let rows: HashMap<&str, &FileRecord> =
        stored.iter().map(|row| (row.path.as_str(), row)).collect();
    let present: HashSet<&str> = candidates.iter().map(|c| c.rel.as_str()).collect();
    let changed = candidates
        .iter()
        .filter(|candidate| {
            rows.get(candidate.rel.as_str())
                .is_none_or(|row| row.size != candidate.size || row.mtime_ns != candidate.mtime_ns)
        })
        .count();
    let removed = stored
        .iter()
        .filter(|row| !present.contains(row.path.as_str()))
        .count();
    changed + removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(rel: &str, size: i64, mtime_ns: i64) -> Candidate {
        Candidate {
            rel: rel.to_owned(),
            path: rel.into(),
            size,
            mtime_ns,
        }
    }

    fn record(path: &str, size: i64, mtime_ns: i64) -> FileRecord {
        FileRecord {
            path: path.to_owned(),
            size,
            mtime_ns,
            sha256: String::new(),
            skipped: None,
        }
    }

    #[test]
    fn new_changed_and_removed_files_are_pending() {
        let stored = vec![
            record("a.md", 1, 1),
            record("b.md", 2, 2),
            record("gone.md", 3, 3),
        ];
        let candidates = vec![
            candidate("a.md", 1, 1),
            candidate("b.md", 2, 9),
            candidate("new.md", 4, 4),
        ];
        assert_eq!(count_pending(&candidates, &stored), 3);
        assert_eq!(count_pending(&candidates[..1], &stored[..1]), 0);
    }
}
