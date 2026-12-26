//! The collection id: a random identifier kept in the collection's folder (`collection.id`)
//! and in the store's meta under `collection_id`. A second folder that writes under the same
//! collection key finds a different id, and is refused instead of mixing its files in.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;

use super::store::PgStore;
use crate::contract::Store;
use crate::error::{Error, Result};

/// Name of the file that holds the id, inside the collection's state folder.
pub const FILE: &str = "collection.id";
/// Key of the id in the store's meta.
pub const META_KEY: &str = "collection_id";

impl PgStore {
    /// Makes the folder's id and the store's id agree, creating whichever is missing. Two
    /// different ids mean another folder owns this collection key: an error that names
    /// `[store] collection`.
    pub fn adopt_collection_id(&mut self, path: &Path) -> Result<()> {
        let local = read_local(path)?;
        let shared = self.meta_get(META_KEY)?;
        let id = match (local, shared) {
            (Some(local), Some(shared)) if local == shared => return Ok(()),
            (Some(_), Some(_)) => {
                return Err(Error::Store {
                    message: "this collection key belongs to another folder: set [store] collection to a key of its own"
                        .to_owned(),
                })
            }
            (Some(id), None) | (None, Some(id)) => id,
            (None, None) => new_id(),
        };
        self.meta_set(META_KEY, &id)?;
        write_local(path, &id)
    }
}

/// The id in the folder, or `None` when there is no file yet.
fn read_local(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_owned())),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn write_local(path: &Path, id: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| Error::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    fs::write(path, format!("{id}\n")).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// 128 random bits as 32 hex characters. The keys of `RandomState` are random per instance,
/// so two hashers of nothing differ; the id is an identifier, not a secret.
fn new_id() -> String {
    let high = RandomState::new().build_hasher().finish();
    let low = RandomState::new().build_hasher().finish();
    format!("{high:016x}{low:016x}")
}
