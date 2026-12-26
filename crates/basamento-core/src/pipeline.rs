//! The default wiring of the pipeline: the one place that names the first implementation of
//! the store. Every other module opens the index through here and then works with the
//! [`Store`] contract only.

use std::path::Path;

use crate::chunk::Splitter;
use crate::commands::Commands;
use crate::config;
use crate::contract::{Chunker, Listing, Parser, Retriever, Source, Store, MODEL_KEY};
#[cfg(feature = "store-qdrant")]
use crate::embed::fetch::JsonClient;
use crate::embed::fetch::{self, HttpFetcher, MODEL, TOKENIZER};
use crate::embed::{self, Embedder};
use crate::error::{Error, Result};
use crate::index::Index;
use crate::parse::Documents;
pub use crate::pdf::child::PdfRunner;
#[cfg(feature = "store-pgvector")]
use crate::pgstore::PgStore;
#[cfg(feature = "store-qdrant")]
use crate::qdrant::QdrantStore;
#[cfg(any(
    feature = "source-s3",
    feature = "source-azblob",
    feature = "source-gdrive"
))]
use crate::remote::{process_env, RemoteSource};
use crate::retrieve::{HybridRetriever, Second};
use crate::scan::LocalFolder;
use crate::Progress;

/// The model a collection uses when `basamento.toml` does not name one.
pub use crate::embed::MODEL_ID as DEFAULT_MODEL;

/// Loads the embedder that the `basamento.toml` of `root` names, fetching its files into the
/// Basamento home first. The model is loaded before the index is touched.
pub fn embedder(
    root: &Path,
    embed: &config::Embed,
    progress: &mut dyn FnMut(Progress),
) -> Result<Box<dyn Embedder>> {
    if let Some(settings) = embed::remote::settings_for(embed)? {
        return Ok(Box::new(embed::remote::RemoteEmbedder::new(settings)?));
    }
    let home = embed::default_home()?;
    let loaded: Box<dyn Embedder> = embed::load_embed(
        &home,
        &root.join(config::CONFIG_FILE),
        embed,
        &HttpFetcher,
        progress,
    )?;
    Ok(loaded)
}

/// Whether the default model's files are in the Basamento home, and how many bytes they take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFootprint {
    /// Whether this run fetched the model.
    pub downloaded: bool,
    /// Size of the model files in bytes.
    pub bytes: u64,
}

/// The footprint of the default model's files in the Basamento `home`.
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
        #[cfg(any(
            feature = "source-s3",
            feature = "source-azblob",
            feature = "source-gdrive"
        ))]
        Some(remote) => {
            let source = RemoteSource::new(remote, &process_env)?
                .with_extensions(extensions)
                .with_gitignore(settings.respect_gitignore);
            Ok(Box::new(source))
        }
        #[cfg(not(any(
            feature = "source-s3",
            feature = "source-azblob",
            feature = "source-gdrive"
        )))]
        Some(_) => Err(Error::Internal(
            "[source] names a remote service, but this build has no remote sources; build with the source-s3, source-azblob or source-gdrive feature".to_owned(),
        )),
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
    Ok(crate::pdf::child::reader())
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

/// The key of a collection in a shared store: `[store] collection` when it is set; otherwise
/// the registered name of the folder (else its folder name), with `@env` added when an
/// environment is chosen.
#[must_use]
pub fn collection_key(root: &Path, store: &config::Store, env: Option<&str>) -> String {
    collection_key_with(root, store, env, registered_name(root).as_deref())
}

/// [`collection_key`] with the registered name given, so the rule can be checked without the
/// user's registry.
#[must_use]
pub fn collection_key_with(
    root: &Path,
    store: &config::Store,
    env: Option<&str>,
    registered: Option<&str>,
) -> String {
    if let Some(key) = store.pgvector.as_ref().and_then(|pg| pg.collection.clone()) {
        return key;
    }
    let base = registered.map_or_else(
        || {
            root.file_name().map_or_else(
                || "collection".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            )
        },
        str::to_owned,
    );
    match env {
        Some(name) => format!("{base}@{name}"),
        None => base,
    }
}

/// The name `basamento collections` registered for `root`, if any.
fn registered_name(root: &Path) -> Option<String> {
    let registry = crate::registry::Registry::load(&crate::registry::default_path().ok()?).ok()?;
    registry.name_of(root).map(str::to_owned)
}

/// Opens the store of the collection at `root` for environment `env`, for reading: the store
/// `basamento.toml` names, under the collection's key. Nothing is created.
pub fn open_collection_store(root: &Path, env: Option<&str>) -> Result<Box<dyn Store>> {
    let config = config::load_env(root, env)?;
    let key = collection_key(root, &config.store, env);
    open_existing_store(&config.store, &key, &crate::init::state_dir(root, env))
}

/// Opens the store `[store]` names for a sync of `collection`, and reports whether a SQLite
/// index was rebuilt. Postgres: the tables are created or checked for `dims` values, and the
/// collection is locked against a second writer.
pub fn open_for_sync_store(
    store: &config::Store,
    collection: &str,
    state: &Path,
    dims: usize,
) -> Result<(Box<dyn Store>, bool)> {
    if let Some(qd) = &store.qdrant {
        return open_qdrant_for_sync(qd, collection, dims);
    }
    let Some(pg) = &store.pgvector else {
        return open_for_sync_sized(state, dims);
    };
    open_pgvector_for_sync(pg, collection, state, dims)
}

#[cfg(feature = "store-qdrant")]
fn open_qdrant_for_sync(
    qd: &config::Qdrant,
    collection: &str,
    dims: usize,
) -> Result<(Box<dyn Store>, bool)> {
    let mut qdrant = connect_qdrant(qd, collection)?;
    qdrant.prepare(dims)?;
    Ok((Box::new(qdrant), false))
}

#[cfg(not(feature = "store-qdrant"))]
fn open_qdrant_for_sync(
    _qd: &config::Qdrant,
    _collection: &str,
    _dims: usize,
) -> Result<(Box<dyn Store>, bool)> {
    Err(no_store_build("qdrant"))
}

#[cfg(feature = "store-pgvector")]
fn open_pgvector_for_sync(
    pg: &config::Pgvector,
    collection: &str,
    state: &Path,
    dims: usize,
) -> Result<(Box<dyn Store>, bool)> {
    let mut pgstore = connect_pgvector(pg, collection)?;
    pgstore.prepare(dims)?;
    pgstore.lock_writer()?;
    pgstore.adopt_collection_id(&state.join(crate::pgstore::COLLECTION_FILE))?;
    Ok((Box::new(pgstore), false))
}

#[cfg(not(feature = "store-pgvector"))]
fn open_pgvector_for_sync(
    _pg: &config::Pgvector,
    _collection: &str,
    _state: &Path,
    _dims: usize,
) -> Result<(Box<dyn Store>, bool)> {
    Err(no_store_build("pgvector"))
}

/// The error for a `[store]` whose backend this build was not compiled with.
#[cfg(not(all(feature = "store-pgvector", feature = "store-qdrant")))]
fn no_store_build(kind: &str) -> Error {
    Error::Store {
        message: format!(
            "[store] type = \"{kind}\", but this build has no {kind} support; build with the store-{kind} feature"
        ),
    }
}

/// Opens the existing store `[store]` names, for reading. Nothing is created.
pub fn open_existing_store(
    store: &config::Store,
    collection: &str,
    state: &Path,
) -> Result<Box<dyn Store>> {
    if let Some(qd) = &store.qdrant {
        return open_qdrant_existing(qd, collection);
    }
    match &store.pgvector {
        None => open_existing(state),
        Some(pg) => open_pgvector_existing(pg, collection),
    }
}

#[cfg(feature = "store-pgvector")]
fn open_pgvector_existing(pg: &config::Pgvector, collection: &str) -> Result<Box<dyn Store>> {
    Ok(Box::new(connect_pgvector(pg, collection)?))
}

#[cfg(not(feature = "store-pgvector"))]
fn open_pgvector_existing(_pg: &config::Pgvector, _collection: &str) -> Result<Box<dyn Store>> {
    Err(no_store_build("pgvector"))
}

#[cfg(feature = "store-qdrant")]
fn open_qdrant_existing(qd: &config::Qdrant, collection: &str) -> Result<Box<dyn Store>> {
    Ok(Box::new(connect_qdrant(qd, collection)?))
}

#[cfg(not(feature = "store-qdrant"))]
fn open_qdrant_existing(_qd: &config::Qdrant, _collection: &str) -> Result<Box<dyn Store>> {
    Err(no_store_build("qdrant"))
}

/// Connects to Postgres with the address the variable `url_env` names. A missing variable is
/// an error that names it; the address itself is never part of an error.
#[cfg(feature = "store-pgvector")]
fn connect_pgvector(pg: &config::Pgvector, collection: &str) -> Result<PgStore> {
    let url = std::env::var(&pg.url_env).map_err(|_| Error::Store {
        message: format!(
            "the environment variable {} is not set; it must hold the Postgres address",
            pg.url_env
        ),
    })?;
    PgStore::connect(&url, &pg.schema, collection, &pg.index)
}

/// Opens the Qdrant store: the address and the collection name `[store]` gives, and the API key
/// the variable `api_key_env` names, when one is set. A missing variable is an error that names it.
#[cfg(feature = "store-qdrant")]
fn connect_qdrant(qd: &config::Qdrant, collection: &str) -> Result<QdrantStore> {
    let key = match &qd.api_key_env {
        None => None,
        Some(name) => Some(std::env::var(name).map_err(|_| Error::Store {
            message: format!(
                "the environment variable {name} is not set; it must hold the Qdrant API key"
            ),
        })?),
    };
    let transport = JsonClient::new(std::time::Duration::from_secs(60))?;
    Ok(QdrantStore::new(
        Box::new(transport),
        &qd.url,
        &qd.collection,
        key,
        collection,
    ))
}

/// The embedding model recorded when the collection's store was last built, if any.
pub fn stored_model(store: &dyn Store) -> Result<Option<String>> {
    store.meta_get(MODEL_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Pgvector;

    const UNSET: &str = "BASAMENTO_TEST_UNSET_PG_URL_7F3A";

    fn pgvector(collection: Option<&str>) -> config::Store {
        config::Store {
            kind: "pgvector".to_owned(),
            qdrant: None,
            pgvector: Some(Pgvector {
                url_env: UNSET.to_owned(),
                schema: "basamento".to_owned(),
                collection: collection.map(str::to_owned),
                index: "exact".to_owned(),
            }),
        }
    }

    #[test]
    fn collection_key_is_the_configured_key_or_the_registered_or_folder_name() {
        let root = Path::new("/somewhere/notes");
        assert_eq!(
            collection_key_with(root, &pgvector(Some("team@prod")), None, Some("reg")),
            "team@prod"
        );
        assert_eq!(
            collection_key_with(root, &pgvector(None), None, None),
            "notes"
        );
        assert_eq!(
            collection_key_with(root, &pgvector(None), None, Some("team")),
            "team"
        );
    }

    #[test]
    fn an_environment_adds_its_name_to_the_default_key_only() {
        let root = Path::new("/somewhere/notes");
        assert_eq!(
            collection_key_with(root, &pgvector(None), Some("prod"), Some("team")),
            "team@prod"
        );
        assert_eq!(
            collection_key_with(root, &pgvector(Some("fixed")), Some("prod"), None),
            "fixed"
        );
    }

    #[cfg(feature = "store-pgvector")]
    #[test]
    fn a_missing_address_variable_is_named_in_the_error() {
        let Err(err) = open_existing_store(&pgvector(None), "notes", Path::new("/none")) else {
            panic!("a missing variable must fail");
        };
        let text = err.to_string();
        assert!(
            text.contains(UNSET),
            "the error must name the variable: {text}"
        );
        assert_eq!(err.code(), "store");
    }
}
