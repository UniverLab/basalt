//! `init`: start a collection in a folder. Never overwrites an existing `basamento.toml`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{CONFIG_FILE, TEMPLATE};
use crate::error::{Error, Result};

/// Name of the folder that holds the index.
pub const INDEX_DIR: &str = ".basamento";

/// Folder of the index and lock of the environment `env`: `.basamento` itself for the settings
/// outside any environment, `.basamento/env/NAME` for a named one. Each keeps its own index.
#[must_use]
pub fn state_dir(root: &Path, env: Option<&str>) -> PathBuf {
    let base = root.join(INDEX_DIR);
    match env {
        None => base,
        Some(name) => base.join("env").join(name),
    }
}

/// What `init` did.
#[derive(Debug, PartialEq, Eq)]
pub enum InitOutcome {
    /// The collection was created.
    Created {
        /// The collection's folder.
        root: PathBuf,
    },
    /// The collection already existed, and was left alone.
    AlreadyExists {
        /// The collection's folder.
        root: PathBuf,
    },
}

/// Creates `basamento.toml` and `.basamento/` in `dir`, unless a collection is already there.
pub fn init(dir: &Path) -> Result<InitOutcome> {
    let config_path = dir.join(CONFIG_FILE);
    if config_path.is_file() {
        return Ok(InitOutcome::AlreadyExists {
            root: dir.to_path_buf(),
        });
    }
    let index_dir = dir.join(INDEX_DIR);
    write(&index_dir, || fs::create_dir_all(&index_dir))?;
    write(&index_dir.join(".gitignore"), || {
        fs::write(index_dir.join(".gitignore"), "*\n")
    })?;
    write(&config_path, || fs::write(&config_path, TEMPLATE))?;
    Ok(InitOutcome::Created {
        root: dir.to_path_buf(),
    })
}

fn write(path: &Path, action: impl FnOnce() -> std::io::Result<()>) -> Result<()> {
    action().map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })
}
