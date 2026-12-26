//! Local embedding models: one vector per passage, and one per query.
//!
//! The default model is `intfloat/multilingual-e5-small`. Its files are fetched once
//! per user (see [`fetch`]) and run on the CPU through ONNX Runtime (see [`onnx`]).
//! Nothing about the documents leaves the machine.

pub mod catalogue;
pub mod fake;
pub mod fetch;
pub mod local;
pub mod onnx;
pub mod ort_runtime;
pub mod remote;

use std::path::Path;

use catalogue::{Entry, Pooling};
use fetch::ModelFiles;

use crate::config;
use crate::contract::Measure;
use crate::error::{Error, Result};
use crate::Progress;

/// Longest input the embedders assume when they do not say: the e5 limit.
pub const DEFAULT_MAX_TOKENS: usize = 512;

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
    /// Longest input the model takes, in tokens of its tokenizer.
    fn max_tokens(&self) -> usize {
        DEFAULT_MAX_TOKENS
    }
}

/// A model ready to open: its identity, how it runs and where its files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// Name stored in the index and in the query cache. A catalogue id for a catalogue model;
    /// `local:<name>:<digest>` for an own one, so any change to its files or settings differs.
    pub identity: String,
    /// How token vectors become one vector.
    pub pooling: Pooling,
    /// Text put before each query.
    pub query_prefix: String,
    /// Text put before each passage.
    pub passage_prefix: String,
    /// Longest input in tokens.
    pub max_tokens: usize,
    /// The model file and the tokenizer file.
    pub files: ModelFiles,
}

/// The identity of the model `embed` names, without downloading anything. For an own model
/// it reads and hashes its folder.
pub fn identity(embed: &config::Embed) -> Result<String> {
    match embed.local.get(&embed.model) {
        Some(own) => local::identity(&embed.model, own),
        None => Ok(embed.model.clone()),
    }
}

/// Measures text in tokens of an embedder's tokenizer: the unit of `[chunk] unit = "tokens"`.
pub struct TokenMeasure<'a>(pub &'a dyn Embedder);

impl Measure for TokenMeasure<'_> {
    fn size(&self, text: &str) -> Result<usize> {
        self.0.count_tokens(text)
    }

    fn limit(&self) -> usize {
        self.0.max_tokens()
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

/// Opens models. ONNX Runtime is the production backend; tests replace it with a fake, so that
/// no model is loaded and nothing is downloaded.
pub trait Backend {
    /// Makes the runtime ready. `home` and `fetcher` let it fetch what it needs on first use.
    fn prepare(
        &self,
        home: &Path,
        fetcher: &dyn fetch::Fetcher,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<()>;

    /// Opens `model`, whose files are present and verified.
    fn open(&self, model: &Model) -> Result<Box<dyn Embedder + Send>>;
}

/// Opens models with ONNX Runtime.
pub struct OnnxBackend;

impl Backend for OnnxBackend {
    fn prepare(
        &self,
        home: &Path,
        fetcher: &dyn fetch::Fetcher,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<()> {
        ort_runtime::prepare(home, fetcher, progress)
    }

    fn open(&self, model: &Model) -> Result<Box<dyn Embedder + Send>> {
        Ok(Box::new(onnx::OnnxEmbedder::new(model)?))
    }
}

/// Loads the model `embed` names: an own model from its folder, or a catalogue model fetched
/// into `home` first. `config_path` is the `basamento.toml` that holds `embed`; it is named when
/// the model is refused.
pub fn load_embed(
    home: &Path,
    config_path: &Path,
    embed: &config::Embed,
    fetcher: &dyn fetch::Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<Box<dyn Embedder + Send>> {
    load_embed_with(home, config_path, embed, fetcher, progress, &OnnxBackend)
}

/// As [`load_embed`], but the model is prepared and opened by `backend`. The name is checked
/// first, then the runtime is prepared, then the model's files are made present.
pub fn load_embed_with(
    home: &Path,
    config_path: &Path,
    embed: &config::Embed,
    fetcher: &dyn fetch::Fetcher,
    progress: &mut dyn FnMut(Progress),
    backend: &dyn Backend,
) -> Result<Box<dyn Embedder + Send>> {
    let source = source_of(config_path, embed)?;
    backend.prepare(home, fetcher, progress)?;
    let model = match source {
        Source::Own(own) => own_model(&embed.model, own)?,
        Source::Catalogue(entry) => catalogue_model(home, entry, fetcher, progress)?,
    };
    backend.open(&model)
}

/// Where the model named in `embed` comes from.
enum Source<'a> {
    /// An own model declared under `[embed.local]`.
    Own(&'a config::local::Local),
    /// A catalogue model.
    Catalogue(&'static Entry),
}

/// Finds the source of `embed`'s model. A name that is neither refuses, naming the file.
fn source_of<'a>(config_path: &Path, embed: &'a config::Embed) -> Result<Source<'a>> {
    if let Some(own) = embed.local.get(&embed.model) {
        return Ok(Source::Own(own));
    }
    catalogue::find(&embed.model)
        .map(Source::Catalogue)
        .ok_or_else(|| Error::Config {
            path: config_path.to_path_buf(),
            message: format!(
                "model {} is not supported; use one of the catalogue models or an own model from [embed.local]",
                embed.model
            ),
        })
}

/// The model of an own folder, its files checked to be present.
fn own_model(name: &str, own: &config::local::Local) -> Result<Model> {
    Ok(Model {
        identity: local::identity(name, own)?,
        pooling: Pooling::parse(&own.pooling).unwrap_or(Pooling::Mean),
        query_prefix: own.query_prefix.clone(),
        passage_prefix: own.passage_prefix.clone(),
        max_tokens: own.max_tokens,
        files: local::files(name, &own.dir)?,
    })
}

/// The vector size of the model `embed` names when it is known without loading the model: the
/// config's `dimensions` for a remote provider, the catalogue's for a catalogue model. `None` for
/// an own model, whose size only the model itself knows.
#[must_use]
pub fn known_dimensions(embed: &config::Embed) -> Option<usize> {
    if embed.provider != "onnx" {
        return embed.dimensions;
    }
    catalogue::find(&embed.model).map(|entry| entry.dimensions)
}

/// The files a first use of `embed` would download and that are not in `home` yet, as the stored
/// file name and size in bytes: the ONNX Runtime archive when its library is missing, then the
/// catalogue model's two files. The stored names are unique across the catalogue, so two models
/// in one matrix never share a row. Own models and remote providers download nothing.
#[must_use]
pub fn pending_downloads(home: Option<&Path>, embed: &config::Embed) -> Vec<(&'static str, u64)> {
    if embed.provider != "onnx" {
        return Vec::new();
    }
    let dir = home.map(fetch::models_dir);
    let runtime = ort_runtime::pending_download(home);
    let models = catalogue::find(&embed.model)
        .into_iter()
        .flat_map(|entry| [&entry.model, &entry.tokenizer])
        .filter(|asset| {
            !dir.as_ref()
                .is_some_and(|dir| dir.join(asset.file).is_file())
        })
        .map(|asset| (asset.file, asset.bytes));
    runtime.into_iter().chain(models).collect()
}

/// Fetches (when absent) and verifies the files of a catalogue entry.
fn catalogue_model(
    home: &Path,
    entry: &Entry,
    fetcher: &dyn fetch::Fetcher,
    progress: &mut dyn FnMut(Progress),
) -> Result<Model> {
    let dir = fetch::models_dir(home);
    let model = fetch::ensure_file(&dir, &entry.model, fetcher, progress)?;
    let tokenizer = fetch::ensure_file(&dir, &entry.tokenizer, fetcher, progress)?;
    Ok(Model {
        identity: entry.id.to_owned(),
        pooling: entry.pooling,
        query_prefix: entry.query_prefix.to_owned(),
        passage_prefix: entry.passage_prefix.to_owned(),
        max_tokens: entry.max_tokens,
        files: ModelFiles { model, tokenizer },
    })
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
    let embedder = load_embed(
        &default_home()?,
        &root.join(crate::config::CONFIG_FILE),
        embed,
        &fetch::HttpFetcher,
        progress,
    )?;
    Ok(embedder)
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
    use std::cell::RefCell;
    use std::fs;

    /// Stands in for ONNX Runtime: records the models it is asked to open and never loads one.
    #[derive(Default)]
    struct FakeBackend {
        opened: RefCell<Vec<Model>>,
    }

    impl Backend for FakeBackend {
        fn prepare(
            &self,
            _home: &Path,
            _fetcher: &dyn fetch::Fetcher,
            _progress: &mut dyn FnMut(Progress),
        ) -> Result<()> {
            Ok(())
        }

        fn open(&self, model: &Model) -> Result<Box<dyn Embedder + Send>> {
            self.opened.borrow_mut().push(model.clone());
            Ok(Box::new(fake::FakeEmbedder::with_model(&model.identity)))
        }
    }

    /// Refuses every download, so a test that would reach the network fails instead.
    struct NoNetwork;

    impl fetch::Fetcher for NoNetwork {
        fn download(&self, url: &str, _dest: &Path) -> std::result::Result<(), String> {
            Err(format!("tests never download: {url}"))
        }
    }

    fn onnx_embed(model: &str) -> config::Embed {
        config::Embed {
            provider: "onnx".to_owned(),
            model: model.to_owned(),
            local: std::collections::BTreeMap::new(),
            api_key_env: None,
            base_url: None,
            dimensions: None,
            price_per_million_tokens: None,
        }
    }

    /// Writes a `basamento.toml` in `root` that declares one own model `mine` in folder `mine`.
    fn own_model_config(root: &Path) -> config::Config {
        let text = "[embed]\nprovider = \"onnx\"\nmodel = \"mine\"\n\n[embed.local.mine]\ndir = \"mine\"\n";
        fs::write(root.join(config::CONFIG_FILE), text).expect("config");
        config::load(root).expect("config loads")
    }

    fn folder_with(root: &Path, files: &[&str]) {
        let dir = root.join("mine");
        fs::create_dir_all(&dir).expect("model folder");
        for name in files {
            fs::write(dir.join(name), b"weights").expect("model file");
        }
    }

    /// Marks the ONNX Runtime library as installed in `home`, so no archive is listed.
    fn runtime_installed(home: &Path) {
        let dir = ort_runtime::ort_dir(home);
        fs::create_dir_all(&dir).expect("runtime dir");
        fs::write(dir.join("libonnxruntime.so"), b"x").expect("runtime file");
    }

    #[test]
    fn passages_and_queries_get_their_prefix() {
        assert_eq!(prefixed(Kind::Passage, "gearbox"), "passage: gearbox");
        assert_eq!(prefixed(Kind::Query, "gearbox"), "query: gearbox");
    }

    #[test]
    fn the_default_model_keeps_its_identity_so_existing_indexes_stay_valid() {
        let embed = onnx_embed(MODEL_ID);
        assert_eq!(identity(&embed).expect("identity"), MODEL_ID);
    }

    #[test]
    fn an_own_model_is_selected_by_name_and_opened_with_its_files() {
        let root = tempfile::tempdir().expect("temp dir");
        folder_with(root.path(), &[local::MODEL_FILE, local::TOKENIZER_FILE]);
        let config = own_model_config(root.path());
        let backend = FakeBackend::default();
        let home = tempfile::tempdir().expect("home");
        let embedder = load_embed_with(
            home.path(),
            &root.path().join(config::CONFIG_FILE),
            &config.embed,
            &NoNetwork,
            &mut |_| {},
            &backend,
        )
        .expect("own model opens");
        let opened = backend.opened.borrow();
        assert_eq!(opened.len(), 1);
        assert!(opened[0].identity.starts_with("local:mine:"));
        assert_eq!(opened[0].files.model, root.path().join("mine/model.onnx"));
        assert_eq!(
            opened[0].files.tokenizer,
            root.path().join("mine/tokenizer.json")
        );
        assert_eq!(embedder.model_id(), opened[0].identity);
    }

    #[test]
    fn an_own_models_settings_reach_the_backend() {
        let root = tempfile::tempdir().expect("temp dir");
        folder_with(root.path(), &[local::MODEL_FILE, local::TOKENIZER_FILE]);
        let text = "[embed]\nprovider = \"onnx\"\nmodel = \"mine\"\n\n[embed.local.mine]\n\
                    dir = \"mine\"\npooling = \"cls\"\nquery_prefix = \"q: \"\n\
                    passage_prefix = \"p: \"\nmax_tokens = 128\n";
        fs::write(root.path().join(config::CONFIG_FILE), text).expect("config");
        let config = config::load(root.path()).expect("config loads");
        let backend = FakeBackend::default();
        let home = tempfile::tempdir().expect("home");
        load_embed_with(
            home.path(),
            &root.path().join(config::CONFIG_FILE),
            &config.embed,
            &NoNetwork,
            &mut |_| {},
            &backend,
        )
        .expect("own model opens");
        let opened = backend.opened.borrow();
        let model = &opened[0];
        assert_eq!(model.pooling, Pooling::Cls);
        assert_eq!(model.query_prefix, "q: ");
        assert_eq!(model.passage_prefix, "p: ");
        assert_eq!(model.max_tokens, 128);
    }

    #[test]
    fn a_missing_tokenizer_is_named_and_the_backend_is_never_asked_to_open() {
        let root = tempfile::tempdir().expect("temp dir");
        folder_with(root.path(), &[local::MODEL_FILE]);
        let config = own_model_config(root.path());
        let backend = FakeBackend::default();
        let home = tempfile::tempdir().expect("home");
        let err = load_embed_with(
            home.path(),
            &root.path().join(config::CONFIG_FILE),
            &config.embed,
            &NoNetwork,
            &mut |_| {},
            &backend,
        )
        .err()
        .expect("a missing tokenizer stops the load");
        assert!(err.to_string().contains("tokenizer.json"), "{err}");
        assert!(backend.opened.borrow().is_empty());
    }

    #[test]
    fn an_edited_own_model_has_another_identity_and_another_cache_key() {
        let root = tempfile::tempdir().expect("temp dir");
        folder_with(root.path(), &[local::MODEL_FILE, local::TOKENIZER_FILE]);
        let config = own_model_config(root.path());
        let before = identity(&config.embed).expect("identity");
        fs::write(root.path().join("mine/model.onnx"), b"edited weights").expect("edit");
        let after = identity(&config.embed).expect("identity");
        assert_ne!(before, after);
        assert_ne!(
            crate::cache::vector_key("text", "onnx", &before, 384),
            crate::cache::vector_key("text", "onnx", &after, 384)
        );
    }

    #[test]
    fn the_catalogue_model_size_is_known_without_loading_and_an_own_one_is_not() {
        assert_eq!(known_dimensions(&onnx_embed(MODEL_ID)), Some(384));
        assert_eq!(
            known_dimensions(&onnx_embed(catalogue::CATALOGUE[1].id)),
            Some(768)
        );
        assert_eq!(known_dimensions(&onnx_embed("mine")), None);
    }

    #[test]
    fn a_catalogue_model_not_yet_in_home_lists_both_files_with_their_sizes() {
        let home = tempfile::tempdir().expect("temp dir");
        runtime_installed(home.path());
        let entry = catalogue::CATALOGUE[1];
        let pending = pending_downloads(Some(home.path()), &onnx_embed(entry.id));
        assert_eq!(
            pending,
            vec![
                (entry.model.file, entry.model.bytes),
                (entry.tokenizer.file, entry.tokenizer.bytes),
            ]
        );
    }

    #[test]
    fn a_file_already_in_home_is_not_listed_again() {
        let home = tempfile::tempdir().expect("temp dir");
        runtime_installed(home.path());
        let entry = catalogue::CATALOGUE[0];
        let models = fetch::models_dir(home.path());
        fs::create_dir_all(&models).expect("models dir");
        fs::write(models.join(entry.model.file), b"x").expect("model file");
        let pending = pending_downloads(Some(home.path()), &onnx_embed(entry.id));
        assert_eq!(pending, vec![(entry.tokenizer.file, entry.tokenizer.bytes)]);
    }

    #[test]
    fn own_models_and_remote_providers_download_nothing_once_the_runtime_is_installed() {
        let home = tempfile::tempdir().expect("temp dir");
        runtime_installed(home.path());
        let mut remote = onnx_embed(MODEL_ID);
        remote.provider = "openai".to_owned();
        assert!(pending_downloads(Some(home.path()), &remote).is_empty());
        assert!(pending_downloads(Some(home.path()), &onnx_embed("mine")).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_runtime_archive_is_listed_until_its_library_is_installed() {
        let home = tempfile::tempdir().expect("temp dir");
        let pending = pending_downloads(Some(home.path()), &onnx_embed("mine"));
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert!(pending[0].0.ends_with(".tgz"));
        runtime_installed(home.path());
        assert!(pending_downloads(Some(home.path()), &onnx_embed("mine")).is_empty());
    }
}
