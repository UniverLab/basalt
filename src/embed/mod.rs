//! Local embedding models: one vector per passage, and one per query.
//!
//! The default model is `intfloat/multilingual-e5-small`. Its files are fetched once
//! per user (see [`fetch`]) and run on the CPU through ONNX Runtime (see [`onnx`]).
//! Nothing about the documents leaves the machine.

pub mod fake;
pub mod fetch;
pub mod onnx;
pub mod ort_runtime;

use std::path::Path;

use crate::error::{Error, Result};
use crate::Progress;

/// Model used when `basalt.toml` does not name one.
pub const MODEL_ID: &str = "intfloat/multilingual-e5-small";

/// Length of every vector the default model returns.
pub const DIMENSIONS: usize = 384;

/// Something that turns text into vectors.
pub trait Embedder {
    /// Name of the model, stored in the index so a model change is noticed.
    fn model_id(&self) -> &str;
    /// Length of each vector this embedder returns.
    fn dimensions(&self) -> usize;
    /// One vector per passage. Each text is prefixed with `passage: ` first.
    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
    /// The vector for a search query. The text is prefixed with `query: ` first.
    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>>;
}

/// Whether a text is a passage stored in the index or a query searched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Passage,
    Query,
}

/// Adds the prefix the e5 models need. Without it the results degrade silently.
#[must_use]
pub fn prefixed(kind: Kind, text: &str) -> String {
    match kind {
        Kind::Passage => format!("passage: {text}"),
        Kind::Query => format!("query: {text}"),
    }
}

/// The Basalt home folder, `~/.basalt`, where models, ONNX Runtime and the list of
/// collections are kept. The `BASALT_HOME` environment variable replaces it (tests use it).
pub fn default_home() -> Result<std::path::PathBuf> {
    if let Some(home) = std::env::var_os("BASALT_HOME") {
        return Ok(std::path::PathBuf::from(home));
    }
    dirs::home_dir()
        .map(|home| home.join(".basalt"))
        .ok_or_else(|| Error::Model("the home folder could not be found".to_owned()))
}

/// Loads the embedder for `model`, fetching what it needs into `home` first.
/// `config_path` is the `basalt.toml` `model` came from, named when it is refused.
///
/// Only the default model is known to Basalt; any other name is a configuration error.
pub fn load(
    home: &Path,
    config_path: &Path,
    model: &str,
    fetcher: &dyn fetch::Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<onnx::OnnxEmbedder> {
    if model != MODEL_ID {
        return Err(Error::Config {
            path: config_path.to_path_buf(),
            message: format!("model {model} is not supported; use {MODEL_ID}"),
        });
    }
    ort_runtime::prepare(home, fetcher, progress)?;
    let files = fetch::model_files(home, fetcher, progress)?;
    onnx::OnnxEmbedder::new(&files.model, &files.tokenizer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passages_and_queries_get_their_prefix() {
        assert_eq!(prefixed(Kind::Passage, "gearbox"), "passage: gearbox");
        assert_eq!(prefixed(Kind::Query, "gearbox"), "query: gearbox");
    }
}
