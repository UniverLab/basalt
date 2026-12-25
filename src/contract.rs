//! The contracts between the stages of the pipeline. Each trait is as small as its callers
//! need, and no stage names another stage's implementation: sync, query, eval, status and the
//! MCP server use these traits only. The first implementations are the local folder (`Source`),
//! the native parsers (`Parser`), the Markdown splitter (`Chunker`), the SQLite index (`Store`)
//! and the hybrid retriever (`Retriever`), wired together in [`crate::pipeline`].
//!
//! This module does no input or output of its own.

use std::collections::HashSet;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::chunk::Passage;
use crate::error::Result;
use crate::migrate::Layout;
use crate::plan::Limits;

/// One item a [`Source`] lists: a stable relative path, its size, and an opaque change mark.
/// Two listings with the same size and mark describe the same content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Path relative to the source root, with `/` separators. Stable across listings.
    pub rel: String,
    pub size: i64,
    /// Opaque text that changes whenever the item changes (the local folder uses the
    /// modification time in nanoseconds).
    pub mark: String,
}

/// What a [`Source`] lists: the items it offers, and the relative path and reason of every
/// item it did not offer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listing {
    pub items: Vec<Item>,
    pub skipped: Vec<(String, String)>,
}

/// Where documents come from.
pub trait Source {
    /// Lists the items under the source root, in a stable order.
    fn list(&self) -> Result<Listing>;
    /// The bytes of one item, read by its relative path.
    fn read(&self, rel: &str) -> Result<Vec<u8>>;
}

/// The text of one file, as a [`Parser`] gives it to a [`Chunker`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    /// Markdown or plain text. `markdown` says which splitting rules apply.
    Text { markdown: bool, text: String },
    /// A PDF's paragraphs, each with the page it starts on, the first page being 1.
    Pages(Vec<(usize, String)>),
}

/// Turns the bytes of one item into [`Content`]. The error is the reason the item is skipped.
pub trait Parser {
    fn parse(&self, rel: &str, bytes: &[u8]) -> std::result::Result<Content, String>;
    /// Version of the output for `rel`. Whoever changes what `parse` returns raises it, so the
    /// parsed text cached under the old version is not used.
    fn version(&self, rel: &str) -> u32;
}

/// Measures text in the unit of the chunk settings: characters or tokens of the embedding model.
pub trait Measure {
    /// The size of `text`, in the unit.
    fn size(&self, text: &str) -> Result<usize>;
}

/// How documents are cut. Values come from `[chunk] strategy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strategy {
    /// Markdown sections and blocks, packed by paragraph.
    Markdown,
    /// Sections, paragraphs, sentences and words, in that order of fallback.
    Recursive,
    /// Equal windows of the unit, ignoring sections.
    Fixed,
    /// Cuts where the meaning of neighbouring sentences changes.
    Semantic,
}

impl Strategy {
    /// Name used in `basalt.toml`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Recursive => "recursive",
            Self::Fixed => "fixed",
            Self::Semantic => "semantic",
        }
    }
}

impl FromStr for Strategy {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        match text {
            "markdown" => Ok(Self::Markdown),
            "recursive" => Ok(Self::Recursive),
            "fixed" => Ok(Self::Fixed),
            "semantic" => Ok(Self::Semantic),
            other => Err(format!(
                "{other} is not a strategy; use markdown, recursive, fixed or semantic"
            )),
        }
    }
}

/// Everything a [`Chunker`] needs to cut a document: the limits, in the unit of `measure`,
/// the strategy and its threshold, and the sentence vectors `semantic` cuts with.
pub struct Cut<'a> {
    pub limits: Limits,
    pub strategy: Strategy,
    pub threshold: f64,
    pub measure: &'a dyn Measure,
    pub sentence_vectors: Option<&'a [Vec<f32>]>,
}

/// Cuts parsed content into passages.
pub trait Chunker {
    fn chunk(&self, content: &Content, cut: &Cut) -> Result<Vec<Passage>>;
}

/// Key in the metadata that holds the model which made the vectors.
pub const MODEL_KEY: &str = "embedding_model";

/// Key in the metadata that holds the passage settings the index was split with.
pub const CHUNKING_KEY: &str = "chunking";

/// Counts of what a [`Store`] holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub files: usize,
    pub passages: usize,
}

/// Where the index lives: passages, their vectors, file records and metadata.
pub trait Store {
    /// Applies one sync's writes in a single transaction: a failure leaves the store as it was.
    fn apply(&mut self, commit: &Commit) -> Result<()>;
    /// Every file record, sorted by path.
    fn files(&self) -> Result<Vec<FileRecord>>;
    /// Ids of the passages matching the words of `text`, best match first, at most `limit`.
    /// Empty when the text has no words.
    fn search_words(&self, text: &str, limit: usize) -> Result<Vec<i64>>;
    /// Ids of the passages whose vectors are nearest to `vector`, nearest first, at most `limit`.
    fn search_vector(&self, vector: &[f32], limit: usize) -> Result<Vec<i64>>;
    /// The passages with these ids, in the order given.
    fn passages(&self, ids: &[i64]) -> Result<Vec<Found>>;
    /// Hashes of the passage texts that already have a vector for `model`.
    fn cached_hashes(&self, model: &str) -> Result<HashSet<String>>;
    /// Stores vectors for passage texts, keyed by the hash of each text.
    fn store_vectors(&mut self, model: &str, items: &[(&str, &[f32])]) -> Result<()>;
    /// A metadata value, if it is set.
    fn meta_get(&self, key: &str) -> Result<Option<String>>;
    /// Sets a metadata value.
    fn meta_set(&mut self, key: &str, value: &str) -> Result<()>;
    /// How many files and passages the store holds.
    fn counts(&self) -> Result<Counts>;
    /// The layout of the store: current, older, or newer than this build.
    fn layout(&self) -> Result<Layout>;
    /// Paths of the files that were read without a skip reason but produced no passages, sorted.
    fn empty_files(&self) -> Result<Vec<String>>;
}

/// Ranks passages for a question. Fusing the searches it runs is its job alone.
pub trait Retriever {
    /// Passages for `text`, best first, at most `limit`. `vector` is the embedding of `text`;
    /// it is needed for `Meaning` and `Hybrid` and ignored by `Words`.
    fn retrieve(
        &self,
        store: &dyn Store,
        text: &str,
        vector: Option<&[f32]>,
        mode: Mode,
        limit: usize,
    ) -> Result<Vec<Hit>>;
}

/// One stored passage, with the file it came from (relative to the collection root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub file: String,
    pub passage: Passage,
}

/// A passage found by a search, with its rowid, which links it to its vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: i64,
    pub entry: Entry,
}

/// What the index knows about one file: the metadata it had when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    /// Path relative to the collection root.
    pub path: String,
    pub size: i64,
    pub mtime_ns: i64,
    /// SHA-256 of the content, in hex; empty when the file could not be read.
    pub sha256: String,
    /// Why the file has no passages, when it was read and skipped.
    pub skipped: Option<String>,
}

/// One sync's writes, applied in a single transaction by [`Store::apply`].
#[derive(Debug, Default)]
pub struct Commit {
    /// Files whose passages, vectors and record are removed first.
    pub drop_files: Vec<String>,
    /// New passages, each with the hash of its text. Vectors come from the cache.
    pub passages: Vec<(Entry, String)>,
    /// Records written after the passages.
    pub files: Vec<FileRecord>,
    /// Model that made the vectors; recorded in the index.
    pub model: String,
    /// Passage settings the passages were split with; recorded in the index.
    pub chunking: String,
}

/// Which searches a query runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Passages that contain the words.
    Words,
    /// Passages whose meaning is near the query.
    Meaning,
    /// Both, merged with reciprocal rank fusion. The default.
    Hybrid,
}

impl Mode {
    /// Name used on the command line and in the JSON output.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Words => "words",
            Self::Meaning => "meaning",
            Self::Hybrid => "hybrid",
        }
    }
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(text: &str) -> std::result::Result<Self, Self::Err> {
        match text {
            "words" => Ok(Self::Words),
            "meaning" => Ok(Self::Meaning),
            "hybrid" => Ok(Self::Hybrid),
            other => Err(format!(
                "{other} is not a mode; use words, meaning or hybrid"
            )),
        }
    }
}

/// 1-based rank of a passage in each search, when that search found it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranks {
    pub words: Option<usize>,
    pub meaning: Option<usize>,
}

/// A passage that matched a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub entry: Entry,
    /// The search that ranked it: `words`, `meaning`, or `hybrid` when both did.
    pub found_by: Mode,
    pub ranks: Ranks,
    /// Fused score; higher is better.
    pub score: f64,
}
