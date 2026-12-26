//! Local embedding models: one vector per passage, and one per query.
//!
//! The default model is `intfloat/multilingual-e5-small`. Its files are fetched once
//! per user (see [`fetch`]) and run on the CPU through ONNX Runtime (see [`onnx`]).
//! Nothing about the documents leaves the machine.

pub mod fake;
pub mod fetch;
pub mod onnx;
pub mod ort_runtime;
pub mod remote;

use std::path::Path;

use crate::contract::Measure;
use crate::error::{Error, Result};
use crate::Progress;

/// Model used when `basamento.toml` does not name one.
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
    /// How many tokens of the model's tokenizer `text` takes.
    fn count_tokens(&self, text: &str) -> Result<usize>;
    /// Tokens a remote service reported in its answers so far; `None` for a local model.
    fn service_tokens(&self) -> Option<usize> {
        None
    }
    /// Texts sent to the model in one call. Sync and the index writer work in these batches.
    fn batch_size(&self) -> usize {
        16
    }
}

/// Measures text in tokens of an embedder's tokenizer: the unit of `[chunk] unit = "tokens"`.
pub struct TokenMeasure<'a>(pub &'a dyn Embedder);

impl Measure for TokenMeasure<'_> {
    fn size(&self, text: &str) -> Result<usize> {
        self.0.count_tokens(text)
    }
}

/// Whether a text is a passage stored in the index or a query searched for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A passage, embedded for the index.
    Passage,
    /// A query, embedded for search.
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

/// The Basamento home folder, `~/.basamento`, where models, ONNX Runtime and the list of
/// collections are kept. The `BASAMENTO_HOME` environment variable replaces it (tests use it).
pub fn default_home() -> Result<std::path::PathBuf> {
    if let Some(home) = std::env::var_os("BASAMENTO_HOME") {
        return Ok(std::path::PathBuf::from(home));
    }
    dirs::home_dir()
        .map(|home| home.join(".basamento"))
        .ok_or_else(|| Error::Model("the home folder could not be found".to_owned()))
}

/// Loads the embedder for `model`, fetching what it needs into `home` first.
/// `config_path` is the `basamento.toml` `model` came from, named when it is refused.
///
/// Only the default model is known to Basamento; any other name is a configuration error.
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

/// Gives the embedder a search or a sync needs, for the collection at `root`. The
/// returned embedder lives as long as the source is kept or until the next call.
pub trait EmbedderSource {
    /// The embedder for the model that `embed` names, for the collection at `root` and its
    /// environment `env` (`None` outside any environment).
    fn embedder(
        &mut self,
        root: &Path,
        env: Option<&str>,
        embed: &crate::config::Embed,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<&mut dyn Embedder>;
}

/// Loads the embedder of `root` from the Basamento home folder, on every call. The command
/// line uses it: one process, one load.
#[derive(Default)]
pub struct FreshLoader {
    held: Option<Box<dyn Embedder + Send>>,
}

impl EmbedderSource for FreshLoader {
    fn embedder(
        &mut self,
        root: &Path,
        env: Option<&str>,
        embed: &crate::config::Embed,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<&mut dyn Embedder> {
        let loaded = load_for_collection(root, env, embed, progress)?;
        Ok(self.held.insert(loaded).as_mut())
    }
}

/// Loads the embedder that the `basamento.toml` of `root` names. `onnx` fetches its files into
/// the Basamento home folder first; `openai` and `ollama` need no files, only their settings
/// and, when named, the API key from the environment.
pub fn load_for_collection(
    root: &Path,
    env: Option<&str>,
    embed: &crate::config::Embed,
    progress: &mut dyn FnMut(Progress),
) -> Result<Box<dyn Embedder + Send>> {
    if let Some(settings) = remote::settings_for(embed)? {
        require_consent(root, env, &settings.base_url, &embed.model)?;
        return Ok(Box::new(remote::RemoteEmbedder::new(settings)?));
    }
    let embedder = load(
        &default_home()?,
        &root.join(crate::config::CONFIG_FILE),
        &embed.model,
        &fetch::HttpFetcher,
        progress,
    )?;
    Ok(Box::new(embedder))
}

/// Refuses to send a question to a remote host that no `sync` has confirmed for this
/// collection. This machine needs no confirmation.
fn require_consent(root: &Path, env: Option<&str>, base_url: &str, model: &str) -> Result<()> {
    if !crate::consent::needs_consent(base_url) {
        return Ok(());
    }
    let host = crate::consent::host_of(base_url);
    let state = root.join(crate::init::INDEX_DIR);
    let record = crate::consent::Consent::load(&state)?;
    if record.is_granted(crate::consent::key_of(env), &host, model) {
        return Ok(());
    }
    Err(Error::Model(format!(
        "sending the question to {host} ({model}) has not been confirmed for this collection; run sync first"
    )))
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
