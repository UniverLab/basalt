//! Keeps the index fresh before a query answers. A few changed files are synced first;
//! more than [`AUTO_SYNC_LIMIT`] are left for `sync`, and the answer says how many.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use crate::config;
use crate::contract::{Item, Store};
use crate::embed::EmbedderSource;
use crate::error::Result;
use crate::index::{index_file, FileRecord};
use crate::init::state_dir;
use crate::lock::SyncLock;
use crate::pipeline;
use crate::sync::{same_stat, sync_locked_in};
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
/// syncs them before the query answers. `source` gives the embedder and is asked only when
/// a sync is needed; `no_sync` skips the whole check.
pub fn refresh(
    root: &Path,
    progress: &mut dyn FnMut(Progress),
    no_sync: bool,
    source: &mut dyn EmbedderSource,
) -> Result<Freshness> {
    refresh_in(root, None, progress, no_sync, source)
}

/// Like [`refresh`], for the environment `env`: its index is checked and its lock taken.
pub fn refresh_in(
    root: &Path,
    env: Option<&str>,
    progress: &mut dyn FnMut(Progress),
    no_sync: bool,
    source: &mut dyn EmbedderSource,
) -> Result<Freshness> {
    let state = state_dir(root, env);
    let config = config::load_env(root, env)?;
    // A Postgres collection has no index file: its store is the index.
    if no_sync || (!config.store.is_shared() && !index_file(&state).is_file()) {
        return Ok(Freshness::default());
    }
    let pending = pending_in(root, env)?;
    // A remote service is asked only by `sync`: a question never sends changed passages.
    let remote = config.embed.provider != "onnx";
    if remote
        || pending == 0
        || pending > AUTO_SYNC_LIMIT
        || !model_is_current(
            pipeline::open_collection_store(root, env)?.as_ref(),
            &config.embed,
        )?
    {
        return Ok(Freshness {
            pending,
            ..Freshness::default()
        });
    }
    let Some(_lock) = SyncLock::acquire_in(&state, QUERY_WAIT)? else {
        return Ok(Freshness {
            pending,
            busy: true,
            ..Freshness::default()
        });
    };
    let embedder = source.embedder(root, env, &config.embed, progress)?;
    sync_locked_in(root, env, embedder, progress)?;
    Ok(Freshness {
        synced: pending,
        ..Freshness::default()
    })
}

/// Files that a sync would change: new, changed by size or time, or no longer present.
/// Only names and metadata are compared, so this reads no file contents.
pub fn pending(root: &Path) -> Result<usize> {
    pending_in(root, None)
}

/// Like [`pending`], for the environment `env`: its source and its index.
pub fn pending_in(root: &Path, env: Option<&str>) -> Result<usize> {
    let config = config::load_env(root, env)?;
    let listing = pipeline::listing(root, &config.source)?;
    let stored = pipeline::open_collection_store(root, env)?.files()?;
    Ok(count_pending(&listing.items, &stored))
}

/// A changed `model` makes a sync embed the whole folder again, which is far more than the
/// files a query may sync; so a query leaves that to `sync`. An index that records no model
/// has never committed a sync, so every file is pending and the limit already applies.
fn model_is_current(store: &dyn Store, embed: &config::Embed) -> Result<bool> {
    let configured = crate::embed::identity(embed)?;
    let stored = pipeline::stored_model(store)?;
    Ok(stored.as_deref().is_none_or(|stored| stored == configured))
}

pub(crate) fn count_pending(items: &[Item], stored: &[FileRecord]) -> usize {
    let rows: HashMap<&str, &FileRecord> =
        stored.iter().map(|row| (row.path.as_str(), row)).collect();
    let present: HashSet<&str> = items.iter().map(|item| item.rel.as_str()).collect();
    let changed = items
        .iter()
        .filter(|item| {
            rows.get(item.rel.as_str())
                .is_none_or(|row| !same_stat(row, item))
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

    fn candidate(rel: &str, size: i64, mtime_ns: i64) -> Item {
        Item {
            rel: rel.to_owned(),
            size,
            mark: mtime_ns.to_string(),
        }
    }

    fn record(path: &str, size: i64, mtime_ns: i64) -> FileRecord {
        FileRecord {
            path: path.to_owned(),
            size,
            mtime_ns,
            sha256: String::new(),
            skipped: None,
            fields_ok: true,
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
