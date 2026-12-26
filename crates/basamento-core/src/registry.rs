//! The registry: which collection names belong to which folders, per user. It holds names
//! and folders only; each collection keeps its files and index inside its own folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::embed::default_home;
use crate::error::{Error, Result};

/// File name of the registry, inside the Basamento home folder.
pub const REGISTRY_FILE: &str = "collections.toml";

/// Longest collection name.
const MAX_NAME: usize = 64;

/// On-disk shape: a `[collections]` table of name = "folder".
#[derive(Debug, Default, Serialize, Deserialize)]
struct Document {
    #[serde(default)]
    collections: BTreeMap<String, PathBuf>,
}

/// The registered collections, loaded from one file and written back by [`Registry::save`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    path: PathBuf,
    entries: BTreeMap<String, PathBuf>,
}

/// The registry file in the user's Basamento home folder.
pub fn default_path() -> Result<PathBuf> {
    Ok(default_home()?.join(REGISTRY_FILE))
}

/// Whether `name` is a valid collection name: 1 to 64 characters from `a-z`, `0-9`, `-`
/// and `_`, starting with a letter or a digit.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && name.len() <= MAX_NAME
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The name a folder gets when none is given: its base name, lowercased, with every
/// character outside the allowed set replaced by `-`. Falls back to `collection`.
#[must_use]
pub fn default_name(folder: &Path) -> String {
    let base = folder
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mapped: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = mapped.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let cut: String = trimmed.chars().take(MAX_NAME).collect();
    if cut.is_empty() {
        "collection".to_owned()
    } else {
        cut
    }
}

impl Registry {
    /// Reads the registry at `path`. A missing file is an empty registry.
    pub fn load(path: &Path) -> Result<Self> {
        let entries = match fs::read_to_string(path) {
            Ok(text) => {
                let document: Document = toml::from_str(&text).map_err(|err| Error::Registry {
                    path: path.to_path_buf(),
                    message: err.message().to_owned(),
                })?;
                document.collections
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => {
                return Err(Error::Io {
                    path: path.to_path_buf(),
                    source,
                })
            }
        };
        Ok(Self {
            path: path.to_path_buf(),
            entries,
        })
    }

    /// Writes the registry: first to a temporary file, then renamed over the old one.
    pub fn save(&self) -> Result<()> {
        let io = |source| Error::Io {
            path: self.path.clone(),
            source,
        };
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(io)?;
        }
        let document = Document {
            collections: self.entries.clone(),
        };
        let text = toml::to_string(&document).map_err(|err| Error::Registry {
            path: self.path.clone(),
            message: err.to_string(),
        })?;
        let tmp = self.path.with_extension("toml.tmp");
        fs::write(&tmp, text).map_err(io)?;
        fs::rename(&tmp, &self.path).map_err(io)
    }

    /// Adds `name` for `folder`, in memory only. Returns `false` when the same folder is
    /// already registered under that name. Refuses a name that another folder holds, with
    /// the first free `name-N` as a suggestion.
    pub fn register(&mut self, name: &str, folder: &Path) -> Result<bool> {
        if !valid_name(name) {
            return Err(Error::BadName {
                name: name.to_owned(),
            });
        }
        match self.entries.get(name) {
            Some(existing) if existing == folder => Ok(false),
            Some(existing) => Err(Error::NameTaken {
                name: name.to_owned(),
                folder: existing.clone(),
                suggestion: self.free_name(name),
            }),
            None => {
                self.entries.insert(name.to_owned(), folder.to_path_buf());
                Ok(true)
            }
        }
    }

    /// Removes a registration, in memory only, and returns the folder it named.
    pub fn forget(&mut self, name: &str) -> Result<PathBuf> {
        match self.entries.remove(name) {
            Some(folder) => Ok(folder),
            None => Err(self.unknown(name)),
        }
    }

    /// The folder registered under `name`.
    pub fn resolve(&self, name: &str) -> Result<&PathBuf> {
        self.entries.get(name).ok_or_else(|| self.unknown(name))
    }

    /// The name registered for `folder`, if any.
    #[must_use]
    pub fn name_of(&self, folder: &Path) -> Option<&str> {
        self.entries
            .iter()
            .find(|(_, path)| path.as_path() == folder)
            .map(|(name, _)| name.as_str())
    }

    /// Every registered name, sorted.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Every registration, sorted by name.
    #[must_use]
    pub fn entries(&self) -> Vec<(&str, &Path)> {
        self.entries
            .iter()
            .map(|(name, folder)| (name.as_str(), folder.as_path()))
            .collect()
    }

    fn unknown(&self, name: &str) -> Error {
        Error::UnknownCollection {
            name: name.to_owned(),
            known: self.names(),
        }
    }

    /// The first `name-N` (N from 2) that no collection holds.
    fn free_name(&self, name: &str) -> String {
        (2..)
            .map(|n| format!("{name}-{n}"))
            .find(|candidate| !self.entries.contains_key(candidate))
            .unwrap_or_else(|| format!("{name}-new"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_allowed_pattern() {
        assert!(valid_name("papers"));
        assert!(valid_name("2025-notes_v2"));
        assert!(!valid_name("-papers"));
        assert!(!valid_name("Papers"));
        assert!(!valid_name("my notes"));
        assert!(!valid_name(""));
        assert!(valid_name(&"a".repeat(64)));
        assert!(!valid_name(&"a".repeat(65)));
    }

    #[test]
    fn a_default_name_comes_from_the_folder_and_is_always_valid() {
        assert_eq!(default_name(Path::new("/home/u/My Notes")), "my-notes");
        assert_eq!(default_name(Path::new("/tmp/Papers")), "papers");
        assert_eq!(default_name(Path::new("/")), "collection");
        assert!(valid_name(&default_name(Path::new("/x/__é__"))));
    }

    #[test]
    fn a_taken_name_is_refused_with_the_next_free_suggestion() {
        let mut registry = Registry {
            path: PathBuf::from("unused"),
            entries: BTreeMap::new(),
        };
        assert!(matches!(registry.register("x", Path::new("/a")), Ok(true)));
        assert!(matches!(registry.register("x", Path::new("/a")), Ok(false)));
        assert!(matches!(
            registry.register("x-2", Path::new("/b")),
            Ok(true)
        ));
        match registry.register("x", Path::new("/c")) {
            Err(Error::NameTaken { suggestion, .. }) => assert_eq!(suggestion, "x-3"),
            other => panic!("expected NameTaken, got {other:?}"),
        }
    }
}
