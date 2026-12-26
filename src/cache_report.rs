//! `cache` and `cache prune`: what the cache holds per stage, and the removal of the entries that
//! no index of the collection uses. Every environment's index counts as an index of the
//! collection, so an entry used by any of them is kept.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::cache::{self, Cache, Freed, StageSize, PARSE, VECTOR};
use crate::config;
use crate::contract::{DIMENSIONS_KEY, MODEL_KEY};
use crate::embed::DIMENSIONS;
use crate::error::Result;
use crate::index::index_file;
use crate::init::{state_dir, INDEX_DIR};
use crate::pipeline;

/// The state folders that hold an index of the collection: the base one, then one per
/// environment. An index is a SQLite file in the folder, or the store `[store]` names.
fn index_states(root: &Path) -> Result<Vec<(Option<String>, PathBuf)>> {
    let base = root.join(INDEX_DIR);
    let mut states = vec![(None, state_dir(root, None))];
    let envs = base.join("env");
    if envs.is_dir() {
        let mut names: Vec<String> = fs::read_dir(&envs)
            .map_err(|source| crate::error::Error::Io {
                path: envs.clone(),
                source,
            })?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            states.push((Some(name.clone()), state_dir(root, Some(&name))));
        }
    }
    let mut found = Vec::new();
    for (env, state) in states {
        let sqlite = index_file(&state).is_file();
        if sqlite
            || config::load_env(root, env.as_deref())?
                .store
                .pgvector
                .is_some()
        {
            found.push((env, state));
        }
    }
    Ok(found)
}

/// The store an index state is read from: the shared store when `[store]` names one, else the
/// SQLite file of the state folder.
fn store_of(
    root: &Path,
    env: Option<&str>,
    state: &Path,
    settings: &config::Config,
) -> Result<Box<dyn crate::contract::Store>> {
    if settings.store.pgvector.is_some() {
        let key = pipeline::collection_key(root, &settings.store, env);
        pipeline::open_existing_store(&settings.store, &key, state)
    } else {
        pipeline::open_read_only(state)
    }
}

/// The `(stage, key)` pairs that the indexes of the collection use.
pub fn kept_entries(root: &Path) -> Result<HashSet<(String, String)>> {
    let runner = pipeline::pdf_runner()?;
    let parser = pipeline::parser(root, &runner);
    let mut keep = HashSet::new();
    for (env, state) in index_states(root)? {
        let settings = config::load_env(root, env.as_deref())?;
        let store = store_of(root, env.as_deref(), &state, &settings)?;
        for record in store.files()? {
            if record.skipped.is_none() && !record.sha256.is_empty() {
                let version = parser.version(&record.path);
                keep.insert((
                    PARSE.to_owned(),
                    cache::parse_key(&record.sha256, "", version),
                ));
            }
        }
        if let Some(model) = store.meta_get(MODEL_KEY)? {
            let dims = store
                .meta_get(DIMENSIONS_KEY)?
                .and_then(|text| text.parse().ok())
                .unwrap_or(DIMENSIONS);
            for hash in store.cached_hashes(&model)? {
                let key = cache::vector_key(&hash, &settings.embed.provider, &model, dims);
                keep.insert((VECTOR.to_owned(), key));
            }
        }
    }
    Ok(keep)
}

/// Removes every entry that no index uses, and says what it freed.
pub fn prune(root: &Path) -> Result<Freed> {
    let keep = kept_entries(root)?;
    let mut cache = Cache::open(root)?;
    cache.prune(&keep)
}

/// The cache of the collection at `root`, per stage, as lines of text.
pub fn describe_sizes(root: &Path) -> Result<String> {
    let cache = Cache::open_read_only(root)?;
    let sizes = cache.sizes()?;
    let mut text = format!("Cache: {}\n", cache::cache_path(root).display());
    if sizes.is_empty() {
        text.push_str("The cache holds no entries.\n");
    }
    for StageSize {
        stage,
        entries,
        bytes,
    } in &sizes
    {
        text.push_str(&format!(
            "{stage}: {entries} entries, {}\n",
            human_bytes(*bytes)
        ));
    }
    Ok(text)
}

/// The line that says what a prune freed.
#[must_use]
pub fn describe_prune(freed: Freed) -> String {
    format!(
        "Pruned {} unused entries and freed {}.",
        freed.entries,
        human_bytes(freed.bytes)
    )
}

/// Bytes with a unit, in binary multiples.
#[must_use]
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS.get(unit).copied().unwrap_or("GiB"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_in_binary_units() {
        assert_eq!(human_bytes(12), "12 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_bytes(3 * 1024 * 1024), "3.0 MiB");
    }
}
