//! Collections as a user sees them: starting one, registering it, listing the registered
//! ones, forgetting one, and choosing which ones a query searches.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::config::find_root;
use crate::error::{Error, Result};
use crate::index::index_path;
use crate::init::{init, InitOutcome};
use crate::pipeline;
use crate::registry::{default_name, Registry};

/// One line of `collections`: what the registry holds and what the index says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Name the user gave the collection.
    pub name: String,
    /// Folder the collection reads from.
    pub folder: PathBuf,
    /// The folder is not there any more.
    pub missing: bool,
    /// Indexed files, skipped ones excluded. `None` when the index could not be read.
    pub files: Option<usize>,
    /// Passages in the index, if it has been built.
    pub passages: Option<usize>,
    /// When the index was last written, i.e. by the last sync.
    pub last_sync: Option<SystemTime>,
    /// Why the index could not be read, when it could not.
    pub problem: Option<String>,
}

/// Starts a collection in `dir` and registers it. The name is `name`, or the folder's
/// name. A folder that is already registered keeps its name. Nothing is written when the
/// name is refused. Returns the init outcome, the name, and whether it was just registered.
pub fn init_collection(
    dir: &Path,
    name: Option<&str>,
    registry: &mut Registry,
) -> Result<(InitOutcome, String, bool)> {
    fs::create_dir_all(dir).map_err(|source| Error::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let folder = canonical(dir)?;
    if let Some(existing) = registry.name_of(&folder) {
        let existing = existing.to_owned();
        return Ok((init(&folder)?, existing, false));
    }
    let name = name.map_or_else(|| default_name(&folder), str::to_owned);
    registry.register(&name, &folder)?;
    let outcome = init(&folder)?;
    registry.save()?;
    Ok((outcome, name, true))
}

/// Registers the collection at `root` if no name holds it, under its folder name or the
/// next free `name-N`. Returns the name when it registered the folder just now.
pub fn ensure_registered(root: &Path, registry: &mut Registry) -> Result<Option<String>> {
    let folder = canonical(root)?;
    if registry.name_of(&folder).is_some() {
        return Ok(None);
    }
    let name = default_name(&folder);
    let name = match registry.register(&name, &folder) {
        Ok(_) => name,
        Err(Error::NameTaken { suggestion, .. }) => {
            registry.register(&suggestion, &folder)?;
            suggestion
        }
        Err(other) => return Err(other),
    };
    registry.save()?;
    Ok(Some(name))
}

/// Every registered collection, with what its index holds. A missing folder is listed
/// with `missing` set; an index that cannot be read is listed with the problem.
#[must_use]
pub fn list(registry: &Registry) -> Vec<Row> {
    registry
        .entries()
        .into_iter()
        .map(|(name, folder)| row(name, folder))
        .collect()
}

fn row(name: &str, folder: &Path) -> Row {
    let mut row = Row {
        name: name.to_owned(),
        folder: folder.to_path_buf(),
        missing: !folder.is_dir(),
        files: None,
        passages: None,
        last_sync: None,
        problem: None,
    };
    if row.missing {
        return row;
    }
    match pipeline::open_collection_store(folder, None) {
        Ok(store) => {
            row.files = store.files().ok().map(|rows| {
                rows.iter()
                    .filter(|record| record.skipped.is_none())
                    .count()
            });
            row.passages = store.counts().ok().map(|counts| counts.passages);
            row.last_sync = fs::metadata(index_path(folder))
                .and_then(|meta| meta.modified())
                .ok();
        }
        Err(err) => row.problem = Some(err.to_string()),
    }
    row
}

/// Removes a registration. The folder and its index are left as they are.
pub fn forget(name: &str, registry: &mut Registry) -> Result<PathBuf> {
    let folder = registry.forget(name)?;
    registry.save()?;
    Ok(folder)
}

/// The collections a query searches, as (name, folder) pairs.
///
/// `all` takes every registered one; `names` takes the ones given (each must be
/// registered); with neither, the collection that holds `cwd` is searched, whether or not
/// it is registered. A `cwd` outside every collection is refused, with the names available.
pub fn select(
    registry: &Registry,
    names: &[String],
    all: bool,
    cwd: &Path,
) -> Result<Vec<(String, PathBuf)>> {
    if all {
        let every: Vec<(String, PathBuf)> = registry
            .entries()
            .into_iter()
            .map(|(name, folder)| (name.to_owned(), folder.to_path_buf()))
            .collect();
        if every.is_empty() {
            return Err(no_collection_here(cwd, registry));
        }
        return Ok(every);
    }
    if !names.is_empty() {
        return names
            .iter()
            .map(|name| {
                registry
                    .resolve(name)
                    .map(|folder| (name.clone(), folder.clone()))
            })
            .collect();
    }
    let root = find_root(cwd).ok_or_else(|| no_collection_here(cwd, registry))?;
    let name = registry
        .name_of(&root)
        .map_or_else(|| default_name(&root), str::to_owned);
    Ok(vec![(name, root)])
}

fn no_collection_here(cwd: &Path, registry: &Registry) -> Error {
    Error::NoCollectionHere {
        start: cwd.to_path_buf(),
        known: registry.names(),
    }
}

/// How long ago `since` was, in words for a person: `just now`, `5 min ago`, `3 h ago`,
/// `2 days ago`.
#[must_use]
pub fn ago(since: SystemTime, now: SystemTime) -> String {
    let secs = now
        .duration_since(since)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86_400),
    }
}

fn canonical(path: &Path) -> Result<PathBuf> {
    path.canonicalize().map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_registers_a_folder_once_and_suffixes_a_taken_name() {
        let base = tempfile::TempDir::new().expect("temp dir");
        let mut registry = Registry::load(&base.path().join("collections.toml")).expect("registry");
        let first = base.path().join("a").join("papers");
        let second = base.path().join("b").join("papers");
        fs::create_dir_all(&first).expect("folder");
        fs::create_dir_all(&second).expect("folder");
        let registered = ensure_registered(&first, &mut registry).expect("register");
        assert_eq!(registered, Some("papers".to_owned()));
        assert_eq!(
            ensure_registered(&first, &mut registry).expect("again"),
            None
        );
        let clash = ensure_registered(&second, &mut registry).expect("clash");
        assert_eq!(clash, Some("papers-2".to_owned()));
        assert_eq!(
            registry.names(),
            vec!["papers".to_owned(), "papers-2".to_owned()]
        );
    }

    #[test]
    fn ages_read_in_words() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100_000);
        assert_eq!(ago(now, now), "just now");
        assert_eq!(ago(now - Duration::from_secs(300), now), "5 min ago");
        assert_eq!(ago(now - Duration::from_secs(7200), now), "2 h ago");
        assert_eq!(ago(now - Duration::from_secs(172_800), now), "2 days ago");
        assert_eq!(ago(now + Duration::from_secs(5), now), "just now");
    }
}
