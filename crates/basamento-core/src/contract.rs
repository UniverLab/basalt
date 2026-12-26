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
use crate::filter::Filter;
use crate::frontmatter::Field;
use crate::migrate::Layout;
use crate::plan::Limits;

/// One item a [`Source`] lists: a stable relative path, its size, and an opaque change mark.
/// Two listings with the same size and mark describe the same content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Path relative to the source root, with `/` separators. Stable across listings.
    pub rel: String,
    /// Size in bytes.
    pub size: i64,
    /// Opaque text that changes whenever the item changes (the local folder uses the
    /// modification time in nanoseconds).
    pub mark: String,
}

/// What a [`Source`] lists: the items it offers, and the relative path and reason of every
/// item it did not offer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listing {
    /// Files that were found and read.
    pub items: Vec<Item>,
    /// Files left out, each with the reason.
    pub skipped: Vec<(String, String)>,
}

/// Where documents come from.
pub trait Source {
    /// Lists the items under the source root, in a stable order.
    fn list(&self) -> Result<Listing>;
    /// The bytes of one item, read by its relative path.
    fn read(&self, rel: &str) -> Result<Vec<u8>>;
    /// The address of one item in its service, with no credentials. `None` for a local folder.
    fn uri(&self, _rel: &str) -> Option<String> {
        None
    }
}

/// The text of one file, as a [`Parser`] gives it to a [`Chunker`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Content {
    /// Markdown or plain text. `markdown` says which splitting rules apply.
    /// `fields` are the YAML block's fields; `fields_ok` is false when the block could not be
    /// read, and the file is then indexed without fields.
    Text {
        /// Whether Markdown splitting rules apply.
        markdown: bool,
        /// The text.
        text: String,
        /// Fields read from the YAML block.
        #[serde(default)]
        fields: Vec<Field>,
        /// Whether the YAML block could be read.
        #[serde(default)]
        fields_ok: bool,
    },
    /// A PDF's paragraphs, each with the page it starts on, the first page being 1.
    Pages(Vec<(usize, String)>),
}

/// Turns the bytes of one item into [`Content`]. The error is the reason the item is skipped.
pub trait Parser {
    /// Reads the bytes of a file as text, or says why it cannot.
    fn parse(&self, rel: &str, bytes: &[u8]) -> std::result::Result<Content, String>;
    /// Version of the output for `rel`. Whoever changes what `parse` returns raises it, so the
    /// parsed text cached under the old version is not used.
    fn version(&self, rel: &str) -> u32;
    /// The settings `parse` depends on for `rel`, beyond the bytes and the version: a command's
    /// argument list, for instance. The parsed text is cached under them.
    fn settings(&self, _rel: &str) -> String {
        String::new()
    }
    /// What the parser is set to: the commands and whether they are confirmed. A change of it
    /// makes `sync` read every file again; empty when there is nothing to say.
    fn state(&self) -> String {
        String::new()
    }
}

/// Measures text in the unit of the chunk settings: characters or tokens of the embedding model.
pub trait Measure {
    /// The size of `text`, in the unit.
    fn size(&self, text: &str) -> Result<usize>;
    /// The longest size a passage with its context may take; unbounded unless the unit has a limit.
    fn limit(&self) -> usize {
        usize::MAX
    }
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
    /// Name used in `basamento.toml`.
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
    /// Size limits a passage must respect.
    pub limits: Limits,
    /// How to find the cut points.
    pub strategy: Strategy,
    /// Similarity below which the text is cut.
    pub threshold: f64,
    /// Measures how alike two sentences are.
    pub measure: &'a dyn Measure,
    /// Embeddings of the sentences, when the strategy uses meaning.
    pub sentence_vectors: Option<&'a [Vec<f32>]>,
    /// Longest parent, when the index keeps parents; `None` otherwise.
    pub parent_max: Option<usize>,
    /// Whether the title and heading path go before each embedded passage.
    pub context: bool,
    /// Counts tokens of the embedding model, when the sync has the model. The context is
    /// shortened until the passage with it fits in the model's limit; `None` keeps it whole.
    pub model: Option<&'a dyn Measure>,
}

/// Cuts parsed content into passages.
pub trait Chunker {
    /// Cuts the content into passages.
    fn chunk(&self, content: &Content, cut: &Cut) -> Result<Vec<Passage>>;
}

/// Key in the metadata that holds the model which made the vectors.
pub const MODEL_KEY: &str = "embedding_model";

/// Key in the metadata that holds the passage settings the index was split with.
pub const CHUNKING_KEY: &str = "chunking";

/// Key in the metadata that holds the vector size the index was built for.
pub const DIMENSIONS_KEY: &str = "embedding_dimensions";

/// Counts of what a [`Store`] holds.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Files counted.
    pub files: usize,
    /// Passages counted.
    pub passages: usize,
}

/// How a word search treats the words of the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordRule {
    /// A passage must hold every word (`--mode words`).
    EveryWord,
    /// A passage must hold at least one word, ranked by relevance (the word side of hybrid).
    AnyWord,
}

/// Where the index lives: passages, their vectors, file records and metadata.
pub trait Store {
    /// Applies one sync's writes in a single transaction: a failure leaves the store as it was.
    fn apply(&mut self, commit: &Commit) -> Result<()>;
    /// Every file record, sorted by path.
    fn files(&self) -> Result<Vec<FileRecord>>;
    /// Ids of the passages matching the words of `text` under `rule`, best match first, at most
    /// `limit`. Empty when the text has no words.
    fn search_words(
        &self,
        text: &str,
        rule: WordRule,
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<i64>>;
    /// Ids of the passages whose vectors are nearest to `vector`, nearest first, at most `limit`.
    fn search_vector(&self, vector: &[f32], filter: &Filter, limit: usize) -> Result<Vec<i64>>;
    /// The passages with these ids, in the order given.
    fn passages(&self, ids: &[i64]) -> Result<Vec<Found>>;
    /// The parents with these ids, in the order given. Empty for an index without parents.
    fn parents(&self, ids: &[i64]) -> Result<Vec<Found>>;
    /// The parent of each passage with these ids, in the order given; `None` when the
    /// passage has no parent.
    fn parent_ids(&self, ids: &[i64]) -> Result<Vec<Option<i64>>>;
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
    /// Every field name the documents have, with its kind and its most frequent values.
    fn fields_summary(&self) -> Result<Vec<FieldSummary>>;
    /// Whether any document has a field with this name.
    fn field_exists(&self, name: &str) -> Result<bool>;
    /// How many files have a YAML block that could not be read.
    fn unreadable_count(&self) -> Result<usize>;
    /// What `status` shows about the store itself, as (label, value) pairs: the connection, the
    /// server's extension version, the size of the tables. Empty for a store with nothing to show.
    fn report(&self) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
    /// Whether the store's tables exist yet: false before the first sync of a shared store.
    fn prepared(&self) -> Result<bool> {
        Ok(true)
    }
}

/// One field of the collection, as `collections` lists it: its kind, and up to ten of its
/// values, most frequent first (ties alphabetical). `more` says there are others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSummary {
    /// Field name.
    pub name: String,
    /// Kind of value, such as text or a list.
    pub kind: String,
    /// Sample values shown.
    pub values: Vec<String>,
    /// Whether more values exist than are shown.
    pub more: bool,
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
        filter: &Filter,
        limit: usize,
    ) -> Result<Vec<Hit>>;
}

/// One stored passage, with the file it came from (relative to the collection root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File the passage comes from.
    pub file: String,
    /// The passage itself.
    pub passage: Passage,
    /// The context line put before the passage in its embedded and word-indexed text; empty
    /// when `[chunk] context` is off. Never shown.
    pub context: String,
}

impl Entry {
    /// The text that is embedded and indexed by words: the context, a newline, then the text.
    #[must_use]
    pub fn embedded_text(&self) -> String {
        if self.context.is_empty() {
            self.passage.text.clone()
        } else {
            format!("{}\n{}", self.context, self.passage.text)
        }
    }
}

/// Where a passage sits in its file: lines for Markdown and text, pages for a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// First line, counted from 1.
    pub start_line: usize,
    /// Last line, counted from 1.
    pub end_line: usize,
    /// First page, for PDFs.
    pub page_start: Option<usize>,
    /// Last page, for PDFs.
    pub page_end: Option<usize>,
}

/// A passage found by a search, with its rowid, which links it to its vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Row id in the index.
    pub id: i64,
    /// The entry that was found.
    pub entry: Entry,
}

/// What the index knows about one file: the metadata it had when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRecord {
    /// Path relative to the collection root.
    pub path: String,
    /// Size in bytes when the file was read.
    pub size: i64,
    /// Modification time when the file was read.
    pub mtime_ns: i64,
    /// SHA-256 of the content, in hex; empty when the file could not be read.
    pub sha256: String,
    /// Why the file has no passages, when it was read and skipped.
    pub skipped: Option<String>,
    /// False when the file's YAML block could not be read: its passages have no fields.
    pub fields_ok: bool,
}

/// One sync's writes, applied in a single transaction by [`Store::apply`].
#[derive(Debug, Default)]
pub struct Commit {
    /// Files whose passages, vectors and record are removed first.
    pub drop_files: Vec<String>,
    /// New passages, each with the hash of its embedded text. Vectors come from the cache.
    pub passages: Vec<(Entry, String)>,
    /// Parents to store, each with the indexes (into `passages`) of the passages it holds.
    /// The entry's passage is the parent: its whole text and its lines or pages.
    pub parents: Vec<(Entry, Vec<usize>)>,
    /// Records written after the passages.
    pub files: Vec<FileRecord>,
    /// The fields of each file whose passages are written, by path; a file with none is listed
    /// with an empty list.
    pub fields: Vec<(String, Vec<Field>)>,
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
    /// Rank by words, if the passage matched by words.
    pub words: Option<usize>,
    /// Rank by meaning, if the passage matched by meaning.
    pub meaning: Option<usize>,
}

/// A passage that matched a query.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// The passage that matched.
    pub entry: Entry,
    /// The search that ranked it: `words`, `meaning`, or `hybrid` when both did.
    pub found_by: Mode,
    /// Rank in each search.
    pub ranks: Ranks,
    /// Fused score; higher is better.
    pub score: f64,
    /// With parents on: where the passages that found this parent sit, best first. Empty
    /// when the index has no parents.
    pub matched: Vec<Location>,
    /// Set when the second pass ordered this hit: its score and the place it had before.
    pub rerank: Option<Rerank>,
}

/// What the second pass said about a hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rerank {
    /// The cross-encoder's score; higher is better.
    pub score: f64,
    /// 1-based place in the order before the second pass.
    pub previous: usize,
}
