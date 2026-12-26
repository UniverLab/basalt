//! The cache: parsed text and vectors, kept in `.basamento/cache.db` and shared by every
//! environment of a collection. Each entry is one value under a key that is a pure function
//! of the inputs that make it (see [`parse_key`], [`vector_key`] and [`query_key`]), so a
//! setting that does not change the output does not change the key.
//!
//! Every value carries a SHA-256 checksum. A value whose checksum does not match is a damaged
//! entry: [`Cache::get`] reports it, and the caller computes the value again and writes it over
//! the damaged row. Writes are one transaction per batch, so an interrupted run leaves no
//! half entry. The rows themselves are read and written by [`crate::index::CacheRows`].

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::index::{sha256_hex, CacheRows};
use crate::init::INDEX_DIR;

/// Stage of parsed text: the output of a parser for one file.
pub const PARSE: &str = "parse";
/// Stage of passage vectors: the embedding of one passage text.
pub const VECTOR: &str = "vector";
/// Stage of question vectors: the embedding of one search query.
pub const QUERY: &str = "query";

/// Name of the cache file inside the `.basamento` folder.
pub const CACHE_FILE: &str = "cache.db";

/// The key of parsed text: the file's SHA-256, the parse settings and the parser version.
#[must_use]
pub fn parse_key(file_sha256: &str, parse_settings: &str, parser_version: u32) -> String {
    key(&[
        PARSE,
        file_sha256,
        parse_settings,
        &parser_version.to_string(),
    ])
}

/// The key of a passage vector: the passage text's hash, the embedding provider, the model and
/// the vector size.
#[must_use]
pub fn vector_key(text_hash: &str, provider: &str, model: &str, dimensions: usize) -> String {
    key(&[VECTOR, text_hash, provider, model, &dimensions.to_string()])
}

/// The key of a question vector: the query's SHA-256, the embedding provider, the model and the
/// vector size.
#[must_use]
pub fn query_key(text_sha256: &str, provider: &str, model: &str, dimensions: usize) -> String {
    key(&[QUERY, text_sha256, provider, model, &dimensions.to_string()])
}

/// SHA-256 of the parts, each length-prefixed so that no two different lists give the same bytes.
fn key(parts: &[&str]) -> String {
    let mut framed = Vec::new();
    for part in parts {
        framed.extend_from_slice(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        framed.extend_from_slice(part.as_bytes());
    }
    sha256_hex(&framed)
}

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// The stored value, whose checksum matches.
    Hit(Vec<u8>),
    /// No entry under this key.
    Miss,
    /// An entry exists but its checksum does not match its value; it must be computed again.
    Damaged,
}

/// Entries and bytes held by one stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSize {
    /// Stage of the pipeline the cache serves.
    pub stage: String,
    /// Entries the stage holds.
    pub entries: usize,
    /// Bytes the stage takes on disk.
    pub bytes: u64,
}

/// What a prune removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Freed {
    /// Entries removed.
    pub entries: usize,
    /// Bytes freed.
    pub bytes: u64,
}

/// An open cache. A cache with no file behind it answers every lookup with a miss.
pub struct Cache {
    rows: CacheRows,
}

impl Cache {
    /// A cache with nothing in it. Used when no cache file exists yet.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            rows: CacheRows::none(),
        }
    }

    /// Opens the cache of the collection at `root`, creating the `.basamento` folder and the file
    /// when needed. On Unix the folder is 0700 and the file 0600; elsewhere the profile's
    /// permissions apply.
    pub fn open(root: &Path) -> Result<Self> {
        let dir = root.join(INDEX_DIR);
        create_private_dir(&dir)?;
        let path = cache_path(root);
        create_private_file(&path)?;
        Ok(Self {
            rows: CacheRows::open(&path)?,
        })
    }

    /// Opens the cache for reading only: writes nothing and creates nothing. When there is no
    /// cache file, the result is [`Cache::empty`].
    pub fn open_read_only(root: &Path) -> Result<Self> {
        let path = cache_path(root);
        if !path.is_file() {
            return Ok(Self::empty());
        }
        Ok(Self {
            rows: CacheRows::open_read_only(&path)?,
        })
    }

    /// The value under `key` in `stage`, or whether it is missing or damaged.
    pub fn get(&self, stage: &str, key: &str) -> Result<Lookup> {
        Ok(match self.rows.get(stage, key)? {
            None => Lookup::Miss,
            Some((value, checksum)) if sha256_hex(&value) == checksum => Lookup::Hit(value),
            Some(_) => Lookup::Damaged,
        })
    }

    /// Writes the entries of one stage in a single transaction. An entry with the same key is
    /// replaced, which is how a damaged entry is repaired.
    pub fn put_all(&mut self, stage: &str, items: &[(String, Vec<u8>)]) -> Result<()> {
        let rows: Vec<(String, Vec<u8>, String)> = items
            .iter()
            .map(|(key, value)| (key.clone(), value.clone(), sha256_hex(value)))
            .collect();
        self.rows.put_rows(stage, &rows)
    }

    /// Entries and bytes per stage, for the stages that have any.
    pub fn sizes(&self) -> Result<Vec<StageSize>> {
        Ok(self
            .rows
            .sizes()?
            .into_iter()
            .map(|(stage, entries, bytes)| StageSize {
                stage,
                entries,
                bytes,
            })
            .collect())
    }

    /// Deletes every entry whose `(stage, key)` is not in `keep`, and says how much it freed.
    pub fn prune(&mut self, keep: &HashSet<(String, String)>) -> Result<Freed> {
        let mut freed = Freed::default();
        let mut victims = Vec::new();
        for (stage, key, bytes) in self.rows.all_rows()? {
            if keep.contains(&(stage.clone(), key.clone())) {
                continue;
            }
            freed.entries += 1;
            freed.bytes += bytes;
            victims.push((stage, key));
        }
        self.rows.delete_rows(&victims)?;
        Ok(freed)
    }
}

/// Path of the cache file of the collection at `root`.
#[must_use]
pub fn cache_path(root: &Path) -> PathBuf {
    root.join(INDEX_DIR).join(CACHE_FILE)
}

fn io_error(path: &Path, source: std::io::Error) -> Error {
    Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn create_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).map_err(|source| io_error(dir, source))?;
    restrict(dir, 0o700)
}

fn create_private_file(path: &Path) -> Result<()> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| io_error(path, source))?;
    restrict(path, 0o600)
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|source| io_error(path, source))
}

#[cfg(not(unix))]
fn restrict(_path: &Path, _mode: u32) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_input_of_a_parse_key_changes_the_key() {
        let base = parse_key("abc", "", 1);
        assert_ne!(base, parse_key("abd", "", 1), "file bytes");
        assert_ne!(base, parse_key("abc", "x", 1), "parse settings");
        assert_ne!(base, parse_key("abc", "", 2), "parser version");
        assert_eq!(base, parse_key("abc", "", 1), "the key is pure");
    }

    #[test]
    fn each_input_of_a_vector_key_changes_the_key() {
        let base = vector_key("h", "local", "m", 384);
        assert_ne!(base, vector_key("i", "local", "m", 384), "text");
        assert_ne!(base, vector_key("h", "other", "m", 384), "provider");
        assert_ne!(base, vector_key("h", "local", "n", 384), "model");
        assert_ne!(base, vector_key("h", "local", "m", 256), "vector size");
        assert_ne!(base, query_key("h", "local", "m", 384), "stage");
    }

    #[test]
    fn each_input_of_a_query_key_changes_the_key() {
        let base = query_key("q", "local", "m", 384);
        assert_ne!(base, query_key("r", "local", "m", 384), "question");
        assert_ne!(base, query_key("q", "other", "m", 384), "provider");
        assert_ne!(base, query_key("q", "local", "n", 384), "model");
        assert_ne!(base, query_key("q", "local", "m", 256), "vector size");
    }

    #[test]
    fn framing_keeps_different_splits_apart() {
        assert_ne!(vector_key("ab", "c", "m", 1), vector_key("a", "bc", "m", 1));
    }
}
