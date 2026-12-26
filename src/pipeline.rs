//! The default wiring of the pipeline: the one place that names the first implementation of
//! the store. Every other module opens the index through here and then works with the
//! [`Store`] contract only.

use std::path::Path;

use crate::chunk::Splitter;
use crate::commands::Commands;
use crate::config;
use crate::contract::{Chunker, Listing, Parser, Retriever, Source, Store, MODEL_KEY};
use crate::embed::fetch::{self, HttpFetcher, MODEL, TOKENIZER};
use crate::embed::{self, Embedder};
use crate::error::{Error, Result};
use crate::index::Index;
use crate::parse::Documents;
pub use crate::pdf::child::PdfRunner;
use crate::remote::{process_env, RemoteSource};
use crate::retrieve::{HybridRetriever, Second};
use crate::scan::LocalFolder;
use crate::Progress;

/// The model a collection uses when `basalt.toml` does not name one.
pub use crate::embed::MODEL_ID as DEFAULT_MODEL;

/// Loads the embedder that the `basalt.toml` of `root` names, fetching its files into the
/// Basalt home first. The model is loaded before the index is touched.
pub fn embedder(
    root: &Path,
    embed: &config::Embed,
    progress: &mut dyn FnMut(Progress),
) -> Result<Box<dyn Embedder>> {
    if let Some(settings) = embed::remote::settings_for(embed)? {
        return Ok(Box::new(embed::remote::RemoteEmbedder::new(settings)?));
    }
    let home = embed::default_home()?;
    let loaded = embed::load(
        &home,
        &root.join(config::CONFIG_FILE),
        &embed.model,
        &HttpFetcher,
        progress,
    )?;
    Ok(Box::new(loaded))
}

/// Whether the default model's files are in the Basalt home, and how many bytes they take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFootprint {
    pub downloaded: bool,
    pub bytes: u64,
}

/// The footprint of the default model's files in the Basalt `home`.
#[must_use]
pub fn model_footprint(home: &Path) -> ModelFootprint {
    let dir = fetch::models_dir(home);
    let downloaded = dir.join(MODEL.file).is_file() && dir.join(TOKENIZER.file).is_file();
    let bytes = [MODEL.file, TOKENIZER.file]
        .iter()
        .filter_map(|name| std::fs::metadata(dir.join(name)).ok())
        .map(|meta| meta.len())
        .sum();
    ModelFootprint { downloaded, bytes }
}

/// The source a sync reads: the local folder, or the remote service `[source]` names.
pub fn source<'a>(root: &'a Path, settings: &'a config::Source) -> Result<Box<dyn Source + 'a>> {
    source_with(root, settings, &[])
}

/// The parser that turns the files of `root` into content, reading PDFs through `reader`.
pub fn parser<'a>(root: &'a Path, runner: &'a PdfRunner) -> Box<dyn Parser + 'a> {
    Box::new(Documents::new(root, runner))
}

/// Like [`parser`], with the commands of `[parse]` that read the other formats and the OCR.
pub fn parser_with<'a>(
    root: &'a Path,
    runner: &'a PdfRunner,
    commands: Commands,
) -> Box<dyn Parser + 'a> {
    Box::new(Documents::with_commands(root, runner, commands))
}

/// Like [`source`], also listing the files with these extensions (those a command reads).
pub fn source_with<'a>(
    root: &'a Path,
    settings: &'a config::Source,
    extensions: &[String],
) -> Result<Box<dyn Source + 'a>> {
    match &settings.remote {
        Some(remote) => {
            let source = RemoteSource::new(remote, &process_env)?
                .with_extensions(extensions)
                .with_gitignore(settings.respect_gitignore);
            Ok(Box::new(source))
        }
        None => Ok(Box::new(
            LocalFolder::new(root, settings).with_extensions(extensions),
        )),
    }
}

/// The chunker that cuts parsed content into passages.
#[must_use]
pub fn chunker() -> Box<dyn Chunker> {
    Box::new(Splitter)
}

/// The runner that reads PDFs with the program running this sync.
pub fn pdf_runner() -> Result<PdfRunner> {
    PdfRunner::this_binary()
        .map_err(|err| Error::Internal(format!("cannot find the program that reads PDFs: {err}")))
}

/// The retriever that ranks passages for a question, with the default weight of meaning.
#[must_use]
pub fn retriever() -> Box<dyn Retriever> {
    Box::new(HybridRetriever::default())
}

/// The retriever with the weight of meaning that `[retrieve] alpha` sets, and the second pass
/// that `[retrieve] rerank` asks for, if any.
#[must_use]
pub fn retriever_with<'a>(alpha: f64, rerank: Option<Second<'a>>) -> Box<dyn Retriever + 'a> {
    Box::new(HybridRetriever { alpha, rerank })
}

/// The files a sync would see under `root`, listed through the default source. Nothing is read.
pub fn listing(root: &Path, settings: &config::Source) -> Result<Listing> {
    source(root, settings)?.list()
}

/// Opens an index that `sync` has already built; fails when there is none.
pub fn open_existing(state: &Path) -> Result<Box<dyn Store>> {
    Ok(Box::new(Index::open_existing_in(state)?))
}

/// Opens the index for a sync, creating or rebuilding it as needed, and reports whether it
/// was rebuilt.
pub fn open_for_sync(state: &Path) -> Result<(Box<dyn Store>, bool)> {
    let (index, rebuilt) = Index::open_for_sync_in(state)?;
    Ok((Box::new(index), rebuilt))
}

/// Like [`open_for_sync`], and makes the vectors `dims` values long. A size change forgets
/// the model in the index, so the sync embeds every passage again.
pub fn open_for_sync_sized(state: &Path, dims: usize) -> Result<(Box<dyn Store>, bool)> {
    let (mut index, rebuilt) = Index::open_for_sync_in(state)?;
    index.fit_dimensions(dims)?;
    Ok((Box::new(index), rebuilt))
}

/// Opens an existing index for reading only; `status` uses it and writes nothing.
pub fn open_read_only(state: &Path) -> Result<Box<dyn Store>> {
    Ok(Box::new(Index::open_read_only_in(state)?))
}

/// The embedding model recorded when the index of `root` was last built, if any.
pub fn stored_model(state: &Path) -> Result<Option<String>> {
    open_existing(state)?.meta_get(MODEL_KEY)
}
