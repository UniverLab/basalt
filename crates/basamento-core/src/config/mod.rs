//! `basamento.toml`: the settings of one collection, and the search for its folder.
//!
//! The file has one section per stage. Each stage receives only its own section; the
//! [`read`] module checks the file, [`env`] picks an environment and [`render`] prints the
//! resolved settings.

pub mod env;
pub mod local;
pub mod read;
pub mod readers;
pub mod remote;
pub mod render;
pub mod store;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::embed::MODEL_ID;
use crate::error::{Error, Result};

/// File name that marks the root of a collection.
pub const CONFIG_FILE: &str = "basamento.toml";

/// Values a `type` or `provider` key accepts in this version.
pub const SOURCE_TYPES: &[&str] = &["local", "s3", "azblob", "gdrive"];
/// Store types the config accepts.
pub const STORE_TYPES: &[&str] = &["sqlite", "pgvector", "qdrant"];
/// Values `[store] index` accepts: a full scan, or an HNSW graph (Postgres only).
pub const INDEXES: &[&str] = &["exact", "hnsw"];
/// Embedding providers the config accepts.
pub const PROVIDERS: &[&str] = &["onnx", "openai", "ollama"];
/// Search modes the config accepts.
pub const MODES: &[&str] = &["words", "meaning", "hybrid"];
/// Values `[chunk] strategy` and `[chunk] unit` accept.
pub const STRATEGIES: &[&str] = &["markdown", "recursive", "fixed", "semantic"];
/// Units a chunk size can be given in.
pub const UNITS: &[&str] = &["chars", "tokens"];
/// Values `[chunk] context` accepts: none, or the document title and heading path.
pub const CONTEXTS: &[&str] = &["none", "headings"];
/// Default cut point of `semantic`: the percentile of distances above which a cut is made.
pub const SEMANTIC_THRESHOLD: f64 = 0.9;

/// Commented file written by `init`. Every key shows its default.
pub const TEMPLATE: &str = "\
# basamento.toml: settings for this collection. A missing section or key takes its default,
# so an empty file works too. Each commented line shows the default it stands for.

[source]
# type = \"local\"                  # local, s3, azblob or gdrive; see docs/reference/config.md
# respect_gitignore = false        # true also leaves out the files that .gitignore lists
# watch = true                     # false leaves this collection out of `watch` and `mcp`

[parse]                          # commands that read other formats; see docs/reference/config.md
# timeout_seconds = 120            # limit of each command run, in seconds (1 or more)
# ocr = [\"ocr-page\", \"{input}\", \"{page}\"]  # your own script, see the reference
# [parse.commands]                 # extension = [program, arguments...]; {input} is the file
# docx = [\"pandoc\", \"{input}\", \"-t\", \"markdown\"]

[chunk]
# max_passage_chars = 1600         # longest passage, in characters, before a long section is split
# overlap_chars = 200              # characters repeated at the start of the next passage
# strategy = \"markdown\"           # markdown, recursive, fixed or semantic
# unit = \"chars\"                  # chars or tokens (tokens of the embedding model)
# semantic_threshold = 0.9         # with strategy = semantic only: where it cuts, from 0 to 1
# parent = false                   # true also keeps parents: whole sections that results return
# parent_max = 6400                # with parent = true only: longest parent (default 4 x max)
# context = \"none\"                # none or headings: title and heading path before each passage

[embed]
# provider = \"onnx\"               # onnx (on this machine), openai or ollama (may send text out)
# model = \"intfloat/multilingual-e5-small\"  # changing it makes query refuse until sync runs again
# base_url = \"https://api.openai.com/v1\"  # openai and ollama only; ollama default http://localhost:11434
# api_key_env = \"OPENAI_API_KEY\"          # name of the variable holding the key; never the key
# dimensions = 1536                # openai only: vector size; without it the first answer decides
# price_per_million_tokens = 0.02  # optional: sync shows the estimated cost in US dollars

[store]
# type = \"sqlite\"                 # where the index is kept: sqlite, pgvector (Postgres) or qdrant
# url = \"http://localhost:6333\"    # qdrant only: address of the server; http only for this machine
# api_key_env = \"BASAMENTO_QDRANT_KEY\" # qdrant only: name of the variable holding the API key
# url_env = \"BASAMENTO_PG_URL\"       # pgvector only: name of the variable holding the address
# schema = \"basamento\"              # pgvector only: schema of the tables; letters, digits, _
# collection = \"notes@prod\"      # pgvector only: key of this collection; default name@env
# collection = \"notes\"           # qdrant only: name of the Qdrant collection
# index = \"exact\"                # pgvector only: exact or hnsw

[retrieve]
# mode = \"hybrid\"                 # words, meaning or hybrid
# alpha = 0.5                      # weight of meaning in hybrid search, from 0 to 1
# top_k = 5                        # passages a query prints, unless --limit says otherwise
# rerank = \"none\"                  # none, or a cross-encoder model that reads the best results again
# rerank_candidates = 50           # how many results of the chosen mode the second pass reads, 5 to 200

[eval]                           # no keys yet

# Environments replace [source] or [store] (or both) when `--env NAME` is given.
# Each one keeps its own index. The whole section is replaced; `type` is required.
# [env.laptop.source]
# type = \"local\"
# [env.laptop.store]
# type = \"sqlite\"
";

/// The resolved settings of a collection, with every default filled in.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Config {
    /// Where the files come from.
    pub source: Source,
    /// How the files are parsed.
    pub parse: Parse,
    /// How the text is cut into passages.
    pub chunk: Chunk,
    /// How passages become vectors.
    pub embed: Embed,
    /// Where the index is kept.
    pub store: Store,
    /// How queries are answered.
    pub retrieve: Retrieve,
    /// How the eval command measures.
    pub eval: Eval,
}

/// `[source]`: where the files come from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Source {
    #[serde(rename = "type")]
    /// Kind of source, such as a local folder.
    pub kind: String,
    /// When true, files that git ignores (`.gitignore`, `.git/info/exclude`) are left out too.
    pub respect_gitignore: bool,
    /// False leaves the collection out of `watch` and of the watchers `mcp` starts.
    /// Written only when false, so the printed settings stay as short as before.
    #[serde(skip_serializing_if = "is_true")]
    pub watch: bool,
    /// The bucket, folder or account of a remote `type`, with the names of the variables that
    /// hold its credentials. `None` for `local`. Only names are kept, never a secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<Remote>,
}

/// `[source]` of a remote type. Every `*_env` field names a variable; `None` takes the
/// provider's usual variable (see the `remote` module).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Remote {
    /// Amazon S3 or a compatible service such as R2 (with `endpoint`).
    S3 {
        /// The bucket.
        bucket: String,
        /// The prefix.
        #[serde(skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        /// The region.
        #[serde(skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        /// The endpoint.
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint: Option<String>,
        /// The access_key_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        access_key_env: Option<String>,
        /// The secret_key_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        secret_key_env: Option<String>,
        /// The session_token_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        session_token_env: Option<String>,
    },
    /// Azure Blob Storage.
    Azblob {
        /// The storage account.
        account: String,
        /// The container holding the files.
        container: String,
        /// The endpoint, when not the account's blob address.
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint: Option<String>,
        /// The prefix.
        #[serde(skip_serializing_if = "Option::is_none")]
        prefix: Option<String>,
        /// The account_key_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        account_key_env: Option<String>,
        /// The sas_token_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        sas_token_env: Option<String>,
    },
    /// A Google Drive folder, by its id.
    Gdrive {
        /// The folder.
        folder: String,
        /// The access_token_env.
        #[serde(skip_serializing_if = "Option::is_none")]
        access_token_env: Option<String>,
    },
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_none_context(value: &String) -> bool {
    value == "none"
}

/// `[parse]`: the commands that turn files Basamento does not read itself into text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Parse {
    /// Extension in lowercase without the dot, to the command: a list of arguments whose
    /// `{input}` is replaced by the file path. Its standard output is the text.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, Vec<String>>,
    /// Command of the same form for PDF pages with no text layer; `{page}` is the page number
    /// when present. Empty means no OCR.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ocr: Vec<String>,
    /// Limit of each command run, in seconds. Each page of OCR is one run.
    #[serde(skip_serializing_if = "is_default_timeout")]
    pub timeout_seconds: u64,
    /// Reader of PDF files: `pdf-extract` (the default), `lopdf`, or a name in `readers`. `None`
    /// means the default, so a collection that does not set it keeps the same cache keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf: Option<String>,
    /// Custom PDF readers: name to command, in the form of `commands`. Its standard output is the
    /// text; a form feed separates the pages.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub readers: BTreeMap<String, Vec<String>>,
}

impl Parse {
    /// The custom PDF reader chosen by `pdf`: its name and command. `None` for the default
    /// readers (`pdf-extract`, `lopdf`) and when no reader is chosen.
    #[must_use]
    pub fn custom_reader(&self) -> Option<(&str, &[String])> {
        let name = self.pdf.as_deref()?;
        let argv = self.readers.get(name)?;
        Some((name, argv.as_slice()))
    }

    /// Whether any command of this `[parse]` would run: a command, an OCR command, or a custom
    /// PDF reader. Those need the person's confirmation first.
    #[must_use]
    pub fn runs_commands(&self) -> bool {
        !self.commands.is_empty() || !self.ocr.is_empty() || self.custom_reader().is_some()
    }
}

/// The default limit of a command run, in seconds.
pub const DEFAULT_TIMEOUT_SECONDS: u64 = 120;

fn is_default_timeout(value: &u64) -> bool {
    *value == DEFAULT_TIMEOUT_SECONDS
}

/// `[chunk]`: how the folder is split into passages.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chunk {
    /// Longest passage, in characters.
    pub max_passage_chars: usize,
    /// Characters shared by neighbouring passages.
    pub overlap_chars: usize,
    /// markdown, recursive, fixed or semantic.
    pub strategy: String,
    /// chars or tokens.
    pub unit: String,
    /// With `semantic` only: the percentile of distances at or above which a cut is made. `None`
    /// otherwise, so the printed settings do not carry a key the reader would refuse.
    pub semantic_threshold: Option<f64>,
    /// Whether the index also keeps parents: whole neighbouring passages that results return.
    /// Written only when on, so the printed settings stay as short as before.
    #[serde(skip_serializing_if = "is_false")]
    pub parent: bool,
    /// Longest parent, in the unit of `max_passage_chars`. `None` means four times the passage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_max: Option<usize>,
    /// none or headings: whether the title and heading path go before each embedded passage.
    #[serde(skip_serializing_if = "is_none_context")]
    pub context: String,
}

impl Chunk {
    /// Longest parent in the unit of the passages: `parent_max`, or four times `max_passage_chars`.
    #[must_use]
    pub fn parent_limit(&self) -> usize {
        self.parent_max.unwrap_or(self.max_passage_chars * 4)
    }
}

/// `[embed]`: the model that makes the meaning vectors.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Embed {
    /// Embedding provider.
    pub provider: String,
    /// Name of the embedding model: a catalogue id, or the name of an own model in `local`.
    pub model: String,
    /// Own models declared under `[embed.local.<name>]`; `model` may name one of them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub local: BTreeMap<String, local::Local>,
    /// Name of the environment variable that holds the provider's API key. Only the name is
    /// written in the file; the key itself is read from the environment when it is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Address of the service for `openai` and `ollama`. `None` for `onnx`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Vector size of `openai` when set; otherwise the first answer decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<usize>,
    /// Price per million tokens in US dollars, for the estimated cost. `None` means unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_per_million_tokens: Option<f64>,
}

/// `[store]`: where the index is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Store {
    #[serde(rename = "type")]
    /// Kind of store.
    pub kind: String,
    /// The Postgres settings; present only when `kind` is `pgvector`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pgvector: Option<Pgvector>,
    /// The Qdrant settings; present only when `kind` is `qdrant`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qdrant: Option<Qdrant>,
}

impl Store {
    /// Whether the index lives on a server that other machines can reach (Postgres, Qdrant), as
    /// opposed to a SQLite file in the state folder.
    #[must_use]
    pub fn is_shared(&self) -> bool {
        self.kind != "sqlite"
    }
}

/// `[store]` for `type = "qdrant"`. The API key is never here: `api_key_env` names the variable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Qdrant {
    /// Address of the server, as written: `https`, or `http` for this machine only.
    pub url: String,
    /// Name of the Qdrant collection that holds the points.
    pub collection: String,
    /// Name of the environment variable that holds the API key, when the server asks for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
}

/// `[store]` for `type = "pgvector"`. Names only: the address itself is read from the
/// environment variable `url_env` names, and never written in the file or printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pgvector {
    /// Name of the environment variable that holds the connection address.
    pub url_env: String,
    /// Schema that holds the tables; several collections can share it. Default `basamento`.
    pub schema: String,
    /// Key of this collection in the shared tables. `None` means the registered name plus
    /// the environment, as `notes@prod`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    /// `exact` (default) or `hnsw`.
    pub index: String,
}

/// `[retrieve]`: the defaults of a query. Flags of `query` win over them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Retrieve {
    /// words, meaning or hybrid.
    pub mode: String,
    /// Weight of meaning in hybrid search, from 0 to 1. 0.5 is the even split.
    pub alpha: f64,
    /// How many hits a query returns.
    pub top_k: usize,
    /// `none`, or the cross-encoder that reads the best candidates again.
    pub rerank: String,
    /// How many of the best results the second pass reads, from 5 to 200.
    pub rerank_candidates: usize,
}

/// `[eval]`: `matrix`, the values each setting takes in `eval --matrix`. The keys are
/// `section.key` (`"chunk.strategy"`), with `section` one of `chunk`, `embed` or `retrieve`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Eval {
    /// Written only when there is a matrix, so the printed settings stay as short as before.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub matrix: BTreeMap<String, Vec<toml::Value>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            source: Source {
                kind: "local".to_owned(),
                respect_gitignore: false,
                watch: true,
                remote: None,
            },
            parse: Parse {
                commands: BTreeMap::new(),
                ocr: Vec::new(),
                timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
                pdf: None,
                readers: BTreeMap::new(),
            },
            chunk: Chunk {
                max_passage_chars: 1600,
                overlap_chars: 200,
                strategy: "markdown".to_owned(),
                unit: "chars".to_owned(),
                semantic_threshold: None,
                parent: false,
                parent_max: None,
                context: "none".to_owned(),
            },
            embed: Embed {
                provider: "onnx".to_owned(),
                model: MODEL_ID.to_owned(),
                local: BTreeMap::new(),
                api_key_env: None,
                base_url: None,
                dimensions: None,
                price_per_million_tokens: None,
            },
            store: Store {
                kind: "sqlite".to_owned(),
                pgvector: None,
                qdrant: None,
            },
            retrieve: Retrieve {
                mode: "hybrid".to_owned(),
                alpha: 0.5,
                top_k: 5,
                rerank: crate::rerank::NONE.to_owned(),
                rerank_candidates: 50,
            },
            eval: Eval::default(),
        }
    }
}

/// The passage settings as the index records them. A change of either one makes `sync`
/// split the folder again, so `status` compares this text with the index.
#[must_use]
pub fn chunking_text(chunk: &Chunk) -> String {
    let mut text = format!(
        "max_passage_chars={};overlap_chars={}",
        chunk.max_passage_chars, chunk.overlap_chars
    );
    // Only the settings that differ from the defaults are written, so an index split with the
    // defaults keeps the text it had before these settings existed.
    if chunk.strategy != "markdown" {
        text.push_str(&format!(";strategy={}", chunk.strategy));
    }
    if chunk.unit != "chars" {
        text.push_str(&format!(";unit={}", chunk.unit));
    }
    if let Some(threshold) = chunk
        .semantic_threshold
        .filter(|t| *t != SEMANTIC_THRESHOLD)
    {
        text.push_str(&format!(";semantic_threshold={threshold}"));
    }
    if chunk.parent {
        text.push_str(";parent=true");
    }
    if let Some(max) = chunk.parent_max {
        text.push_str(&format!(";parent_max={max}"));
    }
    if chunk.context != "none" {
        text.push_str(&format!(";context={}", chunk.context));
    }
    text
}

/// Nearest ancestor of `start` (itself included) that holds a `basamento.toml`.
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

/// Reads and checks `basamento.toml` of a collection root, with the default environment.
pub fn load(root: &Path) -> Result<Config> {
    load_env(root, None)
}

/// Reads and checks `basamento.toml`, then resolves the settings of environment `env`
/// (`None` gives the settings outside any environment).
pub fn load_env(root: &Path, env: Option<&str>) -> Result<Config> {
    let path = root.join(CONFIG_FILE);
    let text = std::fs::read_to_string(&path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    env::resolve(&path, read::parse(&path, &text)?, env)
}
