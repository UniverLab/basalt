//! The second pass: a cross-encoder reads a question with each candidate passage and gives
//! it a score. The model runs locally through ONNX Runtime, like the embedding model.
//!
//! Off by default (`[retrieve] rerank = "none"`). Only the model named in [`MODEL_NAME`] is
//! known to Basamento. Its files are fetched once per user into the models folder.

pub mod fake;
pub mod onnx;
pub mod order;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::config::Retrieve;
use crate::embed::fetch::{self, Asset, Fetcher, HttpFetcher};
use crate::error::{Error, Result};
use crate::Progress;

/// The `rerank` value that turns the second pass off.
pub const NONE: &str = "none";

/// The only second-pass model Basamento knows.
pub const MODEL_NAME: &str = "cross-encoder/mmarco-mMiniLMv2-L12-H384-v1";

/// Values `[retrieve] rerank` accepts.
pub const RERANKERS: &[&str] = &[NONE, MODEL_NAME];

/// `onnx/model.onnx` of Hugging Face revision `1427fd652930e4ba29e8149678df786c240d8825`.
pub const MODEL: Asset = Asset {
    name: "model.onnx",
    url: "https://huggingface.co/cross-encoder/mmarco-mMiniLMv2-L12-H384-v1/resolve/1427fd652930e4ba29e8149678df786c240d8825/onnx/model.onnx",
    file: "mmarco-mminilmv2-l12-h384-v1.onnx",
    bytes: 470_883_696,
    sha256: "3e9a03ed1e966f7c5288dd4230e3d6a9bf5e3a170a06f1f4241c5bca12c6487c",
};

/// `tokenizer.json` of the same revision as [`MODEL`].
pub const TOKENIZER: Asset = Asset {
    name: "tokenizer.json",
    url: "https://huggingface.co/cross-encoder/mmarco-mMiniLMv2-L12-H384-v1/resolve/1427fd652930e4ba29e8149678df786c240d8825/tokenizer.json",
    file: "mmarco-mminilmv2-l12-h384-v1-tokenizer.json",
    bytes: 17_082_660,
    sha256: "62c24cdc13d4c9952d63718d6c9fa4c287974249e16b7ade6d5a85e7bbb75626",
};

/// Scores passages against a question: higher means more relevant. A reranker is shared between
/// searches, so it must be safe to use from more than one thread.
pub trait Reranker: Send + Sync {
    /// One score per passage, in the order given.
    fn score(&self, question: &str, passages: &[&str]) -> Result<Vec<f32>>;
}

/// The second pass the MCP server keeps loaded: the first search loads it, later ones share it.
static HELD: Mutex<Option<Arc<dyn Reranker>>> = Mutex::new(None);

/// Whether the model files and the ONNX Runtime library are on disk under `home`. Nothing is
/// verified or downloaded.
#[must_use]
pub fn installed(home: &Path) -> bool {
    let dir = crate::embed::fetch::models_dir(home);
    dir.join(MODEL.file).is_file()
        && dir.join(TOKENIZER.file).is_file()
        && crate::embed::ort_runtime::installed(home)
}

/// Refuses every name but the one model Basamento knows. `config_path` is named in the error.
fn check_name(config_path: &Path, name: &str) -> Result<()> {
    if name == MODEL_NAME {
        return Ok(());
    }
    Err(Error::Config {
        path: config_path.to_path_buf(),
        message: format!("rerank {name} is not supported; use {MODEL_NAME} or none"),
    })
}

/// Fetches the second-pass files named `name` into `home` and returns their paths: the model,
/// then the tokenizer. `config_path` is the `basamento.toml` the name came from, named when refused.
pub fn fetch_for_query(
    home: &Path,
    config_path: &Path,
    name: &str,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<(PathBuf, PathBuf)> {
    check_name(config_path, name)?;
    crate::embed::ort_runtime::prepare(home, fetcher, progress)?;
    let dir = fetch::models_dir(home);
    let model = fetch::ensure_file(&dir, &MODEL, fetcher, progress)?;
    let tokenizer = fetch::ensure_file(&dir, &TOKENIZER, fetcher, progress)?;
    Ok((model, tokenizer))
}

/// Loads the second-pass model named `name`, fetching its files into `home` first.
/// `config_path` is the `basamento.toml` the name came from, named when it is refused.
pub fn load_for_query(
    home: &Path,
    config_path: &Path,
    name: &str,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<Box<dyn Reranker>> {
    let (model, tokenizer) = fetch_for_query(home, config_path, name, fetcher, progress)?;
    Ok(Box::new(onnx::CrossEncoder::new(&model, &tokenizer)?))
}

/// Like [`load_for_query`], but the model is kept in this process: the first call loads it and
/// every later call returns the same one, without reading or hashing its files again.
pub fn shared_for_query(
    home: &Path,
    config_path: &Path,
    name: &str,
    fetcher: &dyn Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<Arc<dyn Reranker>> {
    check_name(config_path, name)?;
    let mut held = HELD.lock().map_err(|_| {
        Error::Model("the reranker is unusable after an earlier failure".to_owned())
    })?;
    if let Some(loaded) = held.as_ref() {
        return Ok(Arc::clone(loaded));
    }
    let loaded: Arc<dyn Reranker> =
        Arc::from(load_for_query(home, config_path, name, fetcher, progress)?);
    *held = Some(Arc::clone(&loaded));
    Ok(loaded)
}

/// What `sync` fetches before it indexes: the second-pass files when `[retrieve] rerank` asks
/// for them, and nothing otherwise. The model is not loaded, only downloaded when missing.
pub fn fetch_for_command(
    root: &Path,
    retrieve: &Retrieve,
    progress: &mut dyn FnMut(Progress),
) -> Result<()> {
    if retrieve.rerank == NONE {
        return Ok(());
    }
    let home = crate::embed::default_home()?;
    let config_path = root.join(crate::config::CONFIG_FILE);
    fetch_for_query(
        &home,
        &config_path,
        &retrieve.rerank,
        &HttpFetcher,
        progress,
    )
    .map(|_| ())
}

/// A fetcher that refuses every download. The MCP server loads models with it and never downloads.
pub struct Offline;

impl Fetcher for Offline {
    fn download(&self, _url: &str, _dest: &Path) -> std::result::Result<(), String> {
        Err("the MCP server does not download models".to_owned())
    }
}

/// The second pass a command asks for, or none. `rerank = "none"` and `--no-rerank` both give
/// none, and then nothing is loaded. The model is fetched into the Basamento home when needed.
pub fn for_command(
    root: &Path,
    retrieve: &Retrieve,
    no_rerank: bool,
    progress: &mut dyn FnMut(Progress),
) -> Result<Option<Box<dyn Reranker>>> {
    if no_rerank || retrieve.rerank == NONE {
        return Ok(None);
    }
    let home = crate::embed::default_home()?;
    let config_path = root.join(crate::config::CONFIG_FILE);
    load_for_query(
        &home,
        &config_path,
        &retrieve.rerank,
        &HttpFetcher,
        progress,
    )
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_model_is_accepted_by_name() {
        assert!(RERANKERS.contains(&NONE));
        assert!(RERANKERS.contains(&MODEL_NAME));
        assert_eq!(RERANKERS.len(), 2);
    }

    #[test]
    fn nothing_is_installed_in_an_empty_home() {
        let home = std::env::temp_dir().join("basamento-rerank-empty-home-check");
        assert!(!installed(&home));
    }
}
