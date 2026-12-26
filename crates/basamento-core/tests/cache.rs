//! The cache: what a second sync reuses, what a changed setting costs, what a damaged entry
//! does, what the dry run writes, and what prune removes. Temporary folders only; the
//! embedder is a counting fake and the parser counts its calls.

#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::cell::Cell;
use std::fs;
use std::path::Path;

use basamento_core::cache::{self, Cache, Lookup, PARSE, VECTOR};
use basamento_core::cache_report;
use basamento_core::config;
use basamento_core::contract::{Content, Parser};
use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::embed::Embedder;
use basamento_core::error::Result;
use basamento_core::index::index_file;
use basamento_core::init::{init, state_dir};
use basamento_core::pipeline;
use basamento_core::preview;
use basamento_core::preview::Tokens;
use basamento_core::sync::{sync_stages, Stages, SyncReport};
use basamento_core::{Mode, Progress};
use tempfile::TempDir;

/// The fake embedder, counting the passages it embeds.
struct Counting {
    inner: FakeEmbedder,
    embedded: usize,
    queries: usize,
}

impl Counting {
    fn new() -> Self {
        Self {
            inner: FakeEmbedder::new(),
            embedded: 0,
            queries: 0,
        }
    }

    /// A fake whose passage batches fail after the first `calls` of them.
    fn failing_after(calls: usize) -> Self {
        Self {
            inner: FakeEmbedder::new().failing_after(calls),
            embedded: 0,
            queries: 0,
        }
    }
}

impl Embedder for Counting {
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn dimensions(&self) -> usize {
        self.inner.dimensions()
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embedded += texts.len();
        self.inner.embed_passages(texts)
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        self.queries += 1;
        self.inner.embed_query(text)
    }

    fn count_tokens(&self, text: &str) -> Result<usize> {
        self.inner.count_tokens(text)
    }
}

/// A parser that counts how many files it parsed.
struct Counted<'a> {
    inner: &'a dyn Parser,
    parses: Cell<usize>,
}

impl Parser for Counted<'_> {
    fn parse(&self, rel: &str, bytes: &[u8]) -> std::result::Result<Content, String> {
        self.parses.set(self.parses.get() + 1);
        self.inner.parse(rel, bytes)
    }

    fn version(&self, rel: &str) -> u32 {
        self.inner.version(rel)
    }
}

#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    write(dir.path(), "basamento.toml", &settings(1600, 200, 0.5));
    dir
}

/// The settings the tests change: the passage size and the search weight.
#[cfg(test)]
fn settings(max_chars: usize, overlap: usize, alpha: f64) -> String {
    format!(
        "[chunk]\nmax_passage_chars = {max_chars}\noverlap_chars = {overlap}\n\n[retrieve]\nalpha = {alpha}\n"
    )
}

#[cfg(test)]
fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, text).expect("file written");
}

/// One sync of the default environment through the stage contracts, with counts.
/// Returns the report, the number of files parsed and the number of passages embedded.
#[cfg(test)]
fn sync_counted(root: &Path, embedder: &mut Counting) -> (SyncReport, usize, usize) {
    let config = config::load_env(root, None).expect("config");
    let runner = pipeline::pdf_runner().expect("runner");
    let base = pipeline::parser(root, &runner);
    let parser = Counted {
        inner: base.as_ref(),
        parses: Cell::new(0),
    };
    let (mut store, _) = pipeline::open_for_sync(&state_dir(root, None)).expect("store");
    let mut cache = Cache::open(root).expect("cache");
    let source = pipeline::source(root, &config.source).unwrap();
    let chunker = pipeline::chunker();
    let stages = Stages {
        source: source.as_ref(),
        parser: &parser,
        chunker: chunker.as_ref(),
        guard_empty: false,
        allow_empty: false,
    };
    let embedded_before = embedder.embedded;
    let report = sync_stages(
        &stages,
        store.as_mut(),
        embedder,
        &mut cache,
        &config.chunk,
        &config.embed.provider,
        &mut |_: Progress| {},
    )
    .expect("sync");
    let embedded = embedder.embedded - embedded_before;
    (report, parser.parses.get(), embedded)
}

#[cfg(test)]
fn sample_notes(root: &Path) {
    write(
        root,
        "notes/a.md",
        "# Alpha\n\nThe first note talks about calibration.\n",
    );
    write(
        root,
        "notes/b.txt",
        "Beta is a plain text note about sensors.\n",
    );
}

#[test]
fn a_second_sync_with_no_changes_parses_and_embeds_nothing() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    let (first, parses, _) = sync_counted(dir.path(), &mut embedder);
    assert_eq!(parses, 2);
    assert!(first.embedded > 0);

    let mut again = Counting::new();
    let (_, parses, embedded) = sync_counted(dir.path(), &mut again);
    assert_eq!(parses, 0, "unchanged files are not parsed");
    assert_eq!(embedded, 0, "unchanged passages are not embedded");
}

#[test]
fn a_changed_chunk_setting_parses_no_file_again() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);

    write(dir.path(), "basamento.toml", &settings(300, 50, 0.5));
    let mut again = Counting::new();
    let (report, parses, _) = sync_counted(dir.path(), &mut again);
    assert_eq!(
        parses, 0,
        "the parsed text is cached under the parse key, not the chunk"
    );
    assert!(!report.rebuilt);
}

#[test]
fn a_changed_retrieve_setting_parses_and_embeds_nothing() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);

    write(dir.path(), "basamento.toml", &settings(1600, 200, 0.9));
    let mut again = Counting::new();
    let (_, parses, embedded) = sync_counted(dir.path(), &mut again);
    assert_eq!(parses, 0);
    assert_eq!(embedded, 0);
}

#[test]
fn a_rebuilt_index_embeds_nothing_it_has_seen_before() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);

    // A new index with the same model and text: the vectors come from the shared cache.
    fs::remove_file(index_file(&state_dir(dir.path(), None))).expect("index removed");
    write(dir.path(), "basamento.toml", &settings(1600, 200, 0.5));
    let mut other = Counting::new();
    let (_, parses, embedded) = sync_counted(dir.path(), &mut other);
    assert_eq!(
        embedded, 0,
        "a passage equal to a cached one is never embedded again"
    );
    assert_eq!(parses, 0, "the parsed text is cached as well");
}

#[test]
fn a_damaged_entry_is_computed_again_and_counted() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);

    let conn = rusqlite::Connection::open(cache::cache_path(dir.path())).expect("cache file");
    conn.execute(
        "UPDATE entries SET value = X'00' WHERE stage = ?1 AND key IN
         (SELECT key FROM entries WHERE stage = ?1 LIMIT 1)",
        [PARSE],
    )
    .expect("entry damaged");
    drop(conn);

    write(dir.path(), "basamento.toml", &settings(300, 50, 0.5));
    let mut again = Counting::new();
    let (report, parses, _) = sync_counted(dir.path(), &mut again);
    assert_eq!(report.damaged, 1);
    assert_eq!(parses, 1, "only the damaged file is parsed again");
    let cache = Cache::open_read_only(dir.path()).expect("cache");
    let parse_keys = cache.sizes().expect("sizes");
    assert!(parse_keys.iter().any(|size| size.stage == PARSE));
}

#[test]
fn a_dry_run_writes_nothing_and_counts_what_a_sync_would_do() {
    let dir = collection();
    sample_notes(dir.path());
    let before = listing(dir.path());

    let report = preview::preview(dir.path(), None).expect("preview");
    assert_eq!(report.files_new, 2);
    assert_eq!(report.files_reused, 0);
    assert!(report.passages_new > 0);
    assert_eq!(listing(dir.path()), before, "the dry run changes no file");
    assert!(
        !cache::cache_path(dir.path()).exists(),
        "no cache is created"
    );
    assert!(!index_file(&state_dir(dir.path(), None)).exists());
}

#[test]
fn prune_removes_the_entries_no_index_uses_and_says_what_it_freed() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);
    write(
        dir.path(),
        "notes/a.md",
        "# Alpha\n\nA different text now.\n",
    );
    let mut again = Counting::new();
    sync_counted(dir.path(), &mut again);

    let freed = cache_report::prune(dir.path()).expect("prune");
    assert!(freed.entries >= 1, "the old text of a.md is unused");
    assert!(freed.bytes > 0);
    let after = cache_report::prune(dir.path()).expect("second prune");
    assert_eq!(after.entries, 0, "nothing more to remove");
}

#[test]
fn the_cache_folder_and_file_are_private_on_unix() {
    use std::os::unix::fs::PermissionsExt;
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);
    let folder = fs::metadata(dir.path().join(".basamento"))
        .expect("folder")
        .permissions();
    let file = fs::metadata(cache::cache_path(dir.path()))
        .expect("file")
        .permissions();
    assert_eq!(folder.mode() & 0o777, 0o700);
    assert_eq!(file.mode() & 0o777, 0o600);
}

#[test]
fn a_stored_vector_reads_back_only_when_its_checksum_matches() {
    let dir = collection();
    let key = cache::vector_key("h", "local", "m", 2);
    let mut cache = Cache::open(dir.path()).expect("cache");
    cache
        .put_all(VECTOR, &[(key.clone(), vec![1, 2, 3, 4])])
        .expect("written");
    assert_eq!(
        cache.get(VECTOR, &key).expect("read"),
        Lookup::Hit(vec![1, 2, 3, 4])
    );
    assert_eq!(cache.get(VECTOR, "absent").expect("read"), Lookup::Miss);

    let conn = rusqlite::Connection::open(cache::cache_path(dir.path())).expect("cache file");
    conn.execute(
        "UPDATE entries SET value = X'05' WHERE stage = ?1",
        [VECTOR],
    )
    .expect("entry damaged");
    drop(conn);
    assert_eq!(
        cache.get(VECTOR, &key).expect("read"),
        Lookup::Damaged,
        "a value that no longer matches its checksum is damaged"
    );
}

#[test]
fn a_damaged_vector_is_embedded_again_and_counted() {
    let dir = collection();
    sample_notes(dir.path());
    let mut embedder = Counting::new();
    sync_counted(dir.path(), &mut embedder);

    let conn = rusqlite::Connection::open(cache::cache_path(dir.path())).expect("cache file");
    conn.execute(
        "UPDATE entries SET value = X'00' WHERE stage = ?1 AND key IN
         (SELECT key FROM entries WHERE stage = ?1 LIMIT 1)",
        [VECTOR],
    )
    .expect("entry damaged");
    drop(conn);

    // The index is rebuilt, so every passage is looked up in the cache again.
    fs::remove_file(index_file(&state_dir(dir.path(), None))).expect("index removed");
    let mut again = Counting::new();
    let (report, _, embedded) = sync_counted(dir.path(), &mut again);
    assert_eq!(report.damaged, 1);
    assert_eq!(embedded, 1, "only the damaged passage is embedded again");
}

#[cfg(test)]
fn listing(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path.display().to_string());
            }
        }
    }
    found.sort();
    found
}

/// One sync of the environment `env` (`None` for the base), returning its result. The
/// embedder is any embedder, so a failing one can be used.
#[cfg(test)]
fn sync_env(root: &Path, env: Option<&str>, embedder: &mut dyn Embedder) -> Result<SyncReport> {
    let config = config::load_env(root, env)?;
    let runner = pipeline::pdf_runner()?;
    let parser = pipeline::parser(root, &runner);
    let (mut store, _) = pipeline::open_for_sync(&state_dir(root, env))?;
    let mut cache = Cache::open(root)?;
    let source = pipeline::source(root, &config.source).unwrap();
    let chunker = pipeline::chunker();
    let stages = Stages {
        source: source.as_ref(),
        parser: parser.as_ref(),
        chunker: chunker.as_ref(),
        guard_empty: false,
        allow_empty: false,
    };
    sync_stages(
        &stages,
        store.as_mut(),
        embedder,
        &mut cache,
        &config.chunk,
        &config.embed.provider,
        &mut |_: Progress| {},
    )
}

/// The settings plus a second environment `lab` with its own index.
#[cfg(test)]
fn settings_with_lab() -> String {
    format!(
        "{}\n[env.lab.store]\ntype = \"sqlite\"\n",
        settings(1600, 200, 0.5)
    )
}

#[test]
fn a_passage_is_embedded_once_across_environments() {
    let dir = collection();
    write(dir.path(), "basamento.toml", &settings_with_lab());
    sample_notes(dir.path());
    let mut base = Counting::new();
    sync_env(dir.path(), None, &mut base).expect("base sync");
    assert!(base.embedded > 0);

    let mut lab = Counting::new();
    sync_env(dir.path(), Some("lab"), &mut lab).expect("lab sync");
    assert_eq!(lab.embedded, 0, "the vectors come from the shared cache");
}

#[test]
fn an_interrupted_batch_leaves_no_half_entries() {
    let dir = collection();
    let body: String = (0..40)
        .map(|n| format!("Paragraph number {n} has its own words here.\n\n"))
        .collect();
    write(dir.path(), "notes/long.md", &body);
    write(dir.path(), "basamento.toml", &settings(60, 0, 0.5));

    // The first batch of 16 passages is embedded; the second batch fails.
    let mut failing = Counting::failing_after(1);
    assert!(sync_env(dir.path(), None, &mut failing).is_err());

    let cache = Cache::open_read_only(dir.path()).expect("cache");
    let vectors = cache
        .sizes()
        .expect("sizes")
        .into_iter()
        .find(|size| size.stage == VECTOR)
        .map_or(0, |size| size.entries);
    assert_eq!(vectors, 16, "exactly the first batch is in the cache");
    let store = pipeline::open_read_only(&state_dir(dir.path(), None)).expect("index");
    assert_eq!(
        store.counts().expect("counts").passages,
        0,
        "nothing was committed"
    );
}

#[test]
fn a_repeated_question_calls_no_model() {
    let dir = collection();
    sample_notes(dir.path());
    let mut base = Counting::new();
    sync_env(dir.path(), None, &mut base).expect("sync");

    let mut first = Counting::new();
    basamento_core::query(
        dir.path(),
        "calibration",
        Mode::Meaning,
        5,
        Some(&mut first),
    )
    .expect("first query");
    assert_eq!(first.queries, 1);

    let mut second = Counting::new();
    basamento_core::query(
        dir.path(),
        "calibration",
        Mode::Meaning,
        5,
        Some(&mut second),
    )
    .expect("second query");
    assert_eq!(
        second.queries, 0,
        "the question's vector comes from the cache"
    );
}

#[test]
fn prune_keeps_what_another_environment_still_uses() {
    let dir = collection();
    write(dir.path(), "basamento.toml", &settings_with_lab());
    write(dir.path(), "notes/a.md", "Calibration first version.\n");
    sync_env(dir.path(), None, &mut Counting::new()).expect("base sync");
    sync_env(dir.path(), Some("lab"), &mut Counting::new()).expect("lab sync");

    // The base index moves on; the lab index still uses the first version.
    write(dir.path(), "notes/a.md", "Calibration second version.\n");
    sync_env(dir.path(), None, &mut Counting::new()).expect("base sync again");

    let freed = cache_report::prune(dir.path()).expect("prune");
    assert_eq!(freed.entries, 0, "the lab index's entries are kept");
}

#[test]
fn tokens_are_counted_with_the_tokenizer_on_disk() {
    let home = TempDir::new().expect("home");
    let models = basamento_core::embed::fetch::models_dir(home.path());
    fs::create_dir_all(&models).expect("models folder");
    fs::write(
        models.join(basamento_core::embed::fetch::TOKENIZER.file),
        TOKENIZER_JSON,
    )
    .expect("tokenizer written");
    std::env::set_var("BASAMENTO_HOME", home.path());

    let dir = collection();
    write(dir.path(), "notes/a.md", "hello world\n");
    let report = preview::preview(dir.path(), None).expect("preview");
    // "passage: hello world" is four words in this vocabulary.
    assert_eq!(report.tokens, Tokens::Counted(4));
}

/// A word-level tokenizer with a five-word vocabulary; enough to test the counting path.
#[cfg(test)]
const TOKENIZER_JSON: &str = r#"{"version":"1.0","truncation":null,"padding":null,"added_tokens":[],"normalizer":null,"pre_tokenizer":{"type":"Whitespace"},"post_processor":null,"decoder":null,"model":{"type":"WordLevel","vocab":{"[UNK]":0,"passage":1,"hello":2,"world":3,":":4},"unk_token":"[UNK]"}}"#;
