//! `basalt.toml`: the settings of one collection, and the search for its folder.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::embed::MODEL_ID;
use crate::error::{Error, Result};

/// File name that marks the root of a collection.
pub const CONFIG_FILE: &str = "basalt.toml";

/// Commented file written by `init`. Every key shows its default.
pub const TEMPLATE: &str = "\
# basalt.toml: settings for this collection. Each key shows its default.

# Longest passage, in characters, before a long section is split by paragraph.
max_passage_chars = 1600

# Characters repeated at the start of the next passage, so a split does not lose context.
overlap_chars = 200

# Model that makes the meaning vectors. Changing it makes query refuse until sync runs again.
model = \"intfloat/multilingual-e5-small\"

# Index files that .gitignore excludes too. false keeps them out; true indexes them.
respect_gitignore = false
";

/// Settings that change how the folder is split into passages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub max_passage_chars: usize,
    pub overlap_chars: usize,
    /// Name of the embedding model; see [`crate::embed::MODEL_ID`].
    pub model: String,
    /// When true, files that git ignores (`.gitignore`, `.git/info/exclude`) are left out too.
    pub respect_gitignore: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_passage_chars: 1600,
            overlap_chars: 200,
            model: MODEL_ID.to_owned(),
            respect_gitignore: false,
        }
    }
}

/// The passage settings as the index records them. A change of either one makes `sync`
/// split the folder again, so `status` compares this text with the index.
#[must_use]
pub fn chunking_text(config: &Config) -> String {
    format!(
        "max_passage_chars={};overlap_chars={}",
        config.max_passage_chars, config.overlap_chars
    )
}

/// Nearest ancestor of `start` (itself included) that holds a `basalt.toml`.
#[must_use]
pub fn find_root(start: &Path) -> Option<PathBuf> {
    let start = start.canonicalize().ok()?;
    start
        .ancestors()
        .find(|dir| dir.join(CONFIG_FILE).is_file())
        .map(Path::to_path_buf)
}

/// Like [`find_root`], but a missing collection becomes a readable error.
pub fn collection_root(start: &Path) -> Result<PathBuf> {
    find_root(start).ok_or_else(|| Error::NoCollection {
        start: start.to_path_buf(),
    })
}

/// Reads `basalt.toml` from a collection root and checks it.
pub fn load(root: &Path) -> Result<Config> {
    let path = root.join(CONFIG_FILE);
    let text = std::fs::read_to_string(&path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    let config: Config = toml::from_str(&text).map_err(|err| Error::Config {
        path: path.clone(),
        message: err.message().to_owned(),
    })?;
    if config.model.trim().is_empty() {
        return Err(Error::Config {
            path,
            message: "model must name an embedding model".to_owned(),
        });
    }
    if config.max_passage_chars == 0 || config.overlap_chars >= config.max_passage_chars {
        return Err(Error::Config {
            path,
            message: "max_passage_chars must be above 0 and overlap_chars must be smaller than it"
                .to_owned(),
        });
    }
    Ok(config)
}
