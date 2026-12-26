//! Own embedding models: the files in their folder, and the identity that tells one version
//! of them from another.
//!
//! An own model is never downloaded. Its identity is `local:<name>:<digest>`, where the digest
//! covers every regular file in the folder (name and content) and the settings that change
//! what the model computes: pooling, prefixes and the token limit.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::fetch::{file_sha256, ModelFiles};
use crate::config::local::Local;
use crate::error::{Error, Result};

/// The model file every own model folder must hold.
pub const MODEL_FILE: &str = "model.onnx";
/// The tokenizer file every own model folder must hold.
pub const TOKENIZER_FILE: &str = "tokenizer.json";

/// Paths of `model.onnx` and `tokenizer.json` in `dir`. A missing one is named in the error,
/// before any model is opened.
pub fn files(name: &str, dir: &Path) -> Result<ModelFiles> {
    let model = dir.join(MODEL_FILE);
    let tokenizer = dir.join(TOKENIZER_FILE);
    for (file, path) in [(MODEL_FILE, &model), (TOKENIZER_FILE, &tokenizer)] {
        if !path.is_file() {
            return Err(Error::Model(format!(
                "own model {name} has no {file} in {}; put {file} in that folder or fix [embed.local.{name}] dir",
                dir.display()
            )));
        }
    }
    Ok(ModelFiles { model, tokenizer })
}

/// The identity of an own model: `local:<name>:<digest>`. Fails when a file is missing.
pub fn identity(name: &str, local: &Local) -> Result<String> {
    let digest = digest(name, &local.dir, local)?;
    Ok(format!("local:{name}:{digest}"))
}

/// SHA-256 over the regular files of `dir` (sorted by name, each name and content hashed) and
/// then over the settings in `local`, in hex.
pub fn digest(name: &str, dir: &Path, local: &Local) -> Result<String> {
    files(name, dir)?;
    let mut hasher = Sha256::new();
    for path in regular_files(name, dir)? {
        feed(&mut hasher, &file_name(&path));
        feed(&mut hasher, &file_hash(name, &path)?);
    }
    feed(&mut hasher, &local.pooling);
    feed(&mut hasher, &local.query_prefix);
    feed(&mut hasher, &local.passage_prefix);
    feed(&mut hasher, &local.max_tokens.to_string());
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The regular files directly in `dir`, sorted by name. Symlinks count as the file they point to.
fn regular_files(name: &str, dir: &Path) -> Result<Vec<PathBuf>> {
    let read = |source: io::Error| Error::Io {
        path: dir.to_path_buf(),
        source,
    };
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(read)? {
        let path = entry.map_err(read)?.path();
        if path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    if paths.is_empty() {
        return Err(Error::Model(format!(
            "own model {name} has no files in {}",
            dir.display()
        )));
    }
    Ok(paths)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_hash(name: &str, path: &Path) -> Result<String> {
    file_sha256(path).map_err(|source| {
        Error::Model(format!(
            "own model {name}: {} could not be read ({source})",
            path.display()
        ))
    })
}

/// Adds one text to the hash, length first so no two lists of texts give the same bytes.
fn feed(hasher: &mut Sha256, text: &str) {
    hasher.update((text.len() as u64).to_le_bytes());
    hasher.update(text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(dir: &Path) -> Local {
        Local {
            dir: dir.to_path_buf(),
            pooling: "mean".to_owned(),
            query_prefix: String::new(),
            passage_prefix: String::new(),
            max_tokens: 512,
        }
    }

    fn folder_with_both_files() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join(MODEL_FILE), b"weights").expect("write");
        fs::write(dir.path().join(TOKENIZER_FILE), b"{}").expect("write");
        dir
    }

    #[test]
    fn a_missing_tokenizer_is_named_and_stops_before_any_model_opens() {
        let dir = tempfile::tempdir().expect("temp dir");
        fs::write(dir.path().join(MODEL_FILE), b"weights").expect("write");
        let message = files("mine", dir.path()).expect_err("refused").to_string();
        assert!(message.contains(TOKENIZER_FILE), "{message}");
        assert!(message.contains("[embed.local.mine]"), "{message}");
    }

    #[test]
    fn the_identity_changes_with_a_file_or_a_setting() {
        let dir = folder_with_both_files();
        let base = settings(dir.path());
        let first = identity("mine", &base).expect("identity");
        assert!(first.starts_with("local:mine:"), "{first}");
        assert_eq!(first, identity("mine", &base).expect("same"));

        fs::write(dir.path().join(TOKENIZER_FILE), b"{ }").expect("write");
        assert_ne!(first, identity("mine", &base).expect("file edit"));
        fs::write(dir.path().join(TOKENIZER_FILE), b"{}").expect("restore");
        assert_eq!(first, identity("mine", &base).expect("restored"));

        let cls = Local {
            pooling: "cls".to_owned(),
            ..base.clone()
        };
        let prefixed = Local {
            query_prefix: "q: ".to_owned(),
            ..base.clone()
        };
        let shorter = Local {
            max_tokens: 256,
            ..base.clone()
        };
        for changed in [cls, prefixed, shorter] {
            assert_ne!(first, identity("mine", &changed).expect("setting edit"));
        }
    }

    #[test]
    fn a_folder_without_its_files_has_no_identity() {
        let dir = tempfile::tempdir().expect("temp dir");
        assert!(identity("mine", &settings(dir.path())).is_err());
    }
}
