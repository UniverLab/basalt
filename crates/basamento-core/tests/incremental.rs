//! Incremental sync and the query-time freshness check, in temporary folders. The
//! embedder is a counting fake, so each test can say how many passages were embedded.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::fs;
use std::path::Path;
use std::time::Duration;

use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::embed::{Embedder, EmbedderSource, DIMENSIONS};
use basamento_core::error::Result;
use basamento_core::index::Index;
use basamento_core::lock::SyncLock;
use basamento_core::{init, refresh, sync_with, Error, Freshness, SyncReport};
use tempfile::TempDir;

/// A fake embedder that counts the passages it was asked to embed.
struct Counting {
    inner: FakeEmbedder,
    embedded: usize,
}

impl Counting {
    fn new() -> Self {
        Self {
            inner: FakeEmbedder::new(),
            embedded: 0,
        }
    }
}

impl Embedder for Counting {
    fn model_id(&self) -> &str {
        self.inner.model_id()
    }

    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.embedded += texts.len();
        self.inner.embed_passages(texts)
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        self.inner.embed_query(text)
    }

    fn count_tokens(&self, text: &str) -> Result<usize> {
        self.inner.count_tokens(text)
    }
}

#[cfg(test)]
fn collection() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    init(dir.path()).expect("init");
    fs::create_dir_all(dir.path().join("notes")).expect("notes folder");
    dir
}

#[cfg(test)]
fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("folder");
    fs::write(path, text).expect("file written");
}

#[cfg(test)]
fn sync_counting(root: &Path) -> (SyncReport, usize) {
    let mut embedder = Counting::new();
    let report = sync_with(root, &mut embedder, &mut |_| {}).expect("sync");
    (report, embedder.embedded)
}

/// The files holding passages that match `words`, sorted.
#[cfg(test)]
fn words_found(root: &Path, words: &str) -> Vec<String> {
    let index = Index::open_existing(root).expect("index exists");
    let mut files: Vec<String> = index
        .search(words, 50)
        .expect("search")
        .into_iter()
        .map(|hit| hit.entry.file)
        .collect();
    files.sort();
    files
}

/// An embedder source whose embedder is made by `make` each time it is asked for one.
struct Source<F: FnMut() -> Result<Box<dyn Embedder>>> {
    make: F,
    held: Option<Box<dyn Embedder>>,
}

impl<F: FnMut() -> Result<Box<dyn Embedder>>> EmbedderSource for Source<F> {
    fn embedder(
        &mut self,
        _root: &Path,
        _env: Option<&str>,
        _embed: &basamento_core::config::Embed,
        _progress: &mut dyn FnMut(basamento_core::Progress),
    ) -> Result<&mut dyn Embedder> {
        let made = (self.make)()?;
        Ok(self.held.insert(made).as_mut())
    }
}

/// Lets `refresh` run with a source that must not be asked, and returns what it did.
#[cfg(test)]
fn refresh_without_loading(root: &Path, no_sync: bool) -> Freshness {
    let mut source = Source {
        make: || {
            Err(Error::Model(
                "the embedder must not be loaded here".to_owned(),
            ))
        },
        held: None,
    };
    refresh(root, &mut |_| {}, no_sync, &mut source).expect("refresh")
}

#[test]
fn a_second_sync_with_no_changes_embeds_nothing() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "# A\n\nThe gearbox needs oil.\n");
    let (first, embedded) = sync_counting(dir.path());
    assert_eq!(first.changed, 1);
    assert_eq!(embedded, first.passages);
    let (second, embedded) = sync_counting(dir.path());
    assert_eq!(embedded, 0);
    assert_eq!((second.changed, second.removed), (0, 0));
    assert_eq!(second.passages, first.passages);
}

#[test]
fn an_edited_file_embeds_only_its_new_passage() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "Alpha note.\n");
    write(dir.path(), "notes/b.md", "Beta note.\n");
    sync_counting(dir.path());
    write(dir.path(), "notes/b.md", "Gamma note, a longer line.\n");
    let (report, embedded) = sync_counting(dir.path());
    assert_eq!(report.changed, 1);
    assert_eq!(embedded, 1);
    assert_eq!(words_found(dir.path(), "gamma"), vec!["notes/b.md"]);
    assert!(words_found(dir.path(), "beta").is_empty());
}

#[test]
fn a_renamed_file_keeps_its_vectors() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "The lathe needs a new belt.\n");
    sync_counting(dir.path());
    fs::rename(
        dir.path().join("notes/a.md"),
        dir.path().join("notes/moved.md"),
    )
    .expect("renamed");
    let (report, embedded) = sync_counting(dir.path());
    assert_eq!(embedded, 0);
    assert_eq!(report.removed, 1);
    assert_eq!(words_found(dir.path(), "lathe"), vec!["notes/moved.md"]);
}

#[test]
fn deleted_files_leave_the_index_on_the_next_sync() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "Kiln temperature log.\n");
    sync_counting(dir.path());
    fs::remove_file(dir.path().join("notes/a.md")).expect("deleted");
    let (report, _) = sync_counting(dir.path());
    assert_eq!(report.removed, 1);
    assert_eq!(report.passages, 0);
    assert!(words_found(dir.path(), "kiln").is_empty());
}

#[test]
fn ragignore_excludes_files_and_a_newly_ignored_file_leaves_the_index() {
    let dir = collection();
    write(dir.path(), "notes/keep.md", "Public chapter.\n");
    write(dir.path(), "notes/secret.md", "Private chapter.\n");
    sync_counting(dir.path());
    assert_eq!(words_found(dir.path(), "private"), vec!["notes/secret.md"]);
    write(dir.path(), ".ragignore", "notes/secret.md\n");
    let (report, _) = sync_counting(dir.path());
    assert_eq!(report.removed, 1);
    assert!(words_found(dir.path(), "private").is_empty());
    assert_eq!(words_found(dir.path(), "public"), vec!["notes/keep.md"]);
}

#[test]
fn ragignore_matches_patterns_inside_folders_as_gitignore_does() {
    let dir = collection();
    write(dir.path(), "notes/deep/draft.md", "Unfinished draft.\n");
    write(dir.path(), "notes/final.md", "Finished text.\n");
    write(dir.path(), ".ragignore", "*.md\n!final.md\n");
    sync_counting(dir.path());
    assert_eq!(words_found(dir.path(), "finished"), vec!["notes/final.md"]);
    assert!(words_found(dir.path(), "unfinished").is_empty());
}

#[test]
fn hidden_files_and_build_folders_are_always_excluded() {
    let dir = collection();
    write(dir.path(), "notes/visible.md", "Visible passage.\n");
    write(dir.path(), "notes/.hidden.md", "Hidden passage.\n");
    write(
        dir.path(),
        "notes/node_modules/dep.md",
        "Dependency passage.\n",
    );
    write(dir.path(), "notes/target/build.md", "Build passage.\n");
    write(dir.path(), ".git/config.md", "Git passage.\n");
    sync_counting(dir.path());
    assert_eq!(words_found(dir.path(), "visible"), vec!["notes/visible.md"]);
    for word in ["hidden", "dependency", "build", "git"] {
        assert!(words_found(dir.path(), word).is_empty(), "{word}");
    }
}

#[test]
fn git_ignored_files_are_indexed_unless_the_config_says_otherwise() {
    let dir = collection();
    write(dir.path(), ".gitignore", "notes/drafts.md\n");
    write(dir.path(), "notes/drafts.md", "Drafted idea.\n");
    sync_counting(dir.path());
    assert_eq!(words_found(dir.path(), "drafted"), vec!["notes/drafts.md"]);

    let config = fs::read_to_string(dir.path().join("basamento.toml")).expect("config");
    assert!(config.contains("# respect_gitignore = false"), "{config}");
    fs::write(
        dir.path().join("basamento.toml"),
        config.replace("# respect_gitignore = false", "respect_gitignore = true"),
    )
    .expect("config written");
    let (report, _) = sync_counting(dir.path());
    assert_eq!(report.removed, 1);
    assert!(words_found(dir.path(), "drafted").is_empty());
}

#[test]
fn a_failed_batch_keeps_the_old_index_and_the_next_sync_finishes_it() {
    let dir = collection();
    for n in 0..20 {
        write(
            dir.path(),
            &format!("notes/{n:02}.md"),
            &format!("Passage number {n}.\n"),
        );
    }
    let mut failing = FakeEmbedder::new().failing_after(1);
    let result = sync_with(dir.path(), &mut failing, &mut |_| {});
    assert!(result.is_err(), "the second batch must fail");
    assert!(words_found(dir.path(), "passage").is_empty());

    let (report, embedded) = sync_counting(dir.path());
    assert_eq!(report.passages, 20);
    assert_eq!(embedded, 4, "the first batch of 16 was kept");
    assert_eq!(words_found(dir.path(), "passage").len(), 20);
}

#[test]
fn a_changed_model_embeds_every_passage_again() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "Model swap passage.\n");
    let (first, _) = sync_counting(dir.path());
    let mut other = FakeEmbedder::with_model("someone/other-model");
    let report = sync_with(dir.path(), &mut other, &mut |_| {}).expect("sync");
    assert_eq!(report.embedded, first.passages);
    assert_eq!(report.passages, first.passages);
}

#[test]
fn a_sync_that_finds_the_collection_busy_is_refused() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "Busy passage.\n");
    let _held = SyncLock::acquire(dir.path(), Duration::ZERO)
        .expect("lock file")
        .expect("lock taken");
    let mut embedder = Counting::new();
    let Err(err) = sync_with(dir.path(), &mut embedder, &mut |_| {}) else {
        panic!("a busy collection must refuse the sync");
    };
    assert_eq!(err.code(), "busy");
    assert_eq!(embedder.embedded, 0);
}

#[test]
fn a_query_finds_the_collection_busy_and_answers_from_the_index() {
    let dir = collection();
    write(dir.path(), "notes/a.md", "Settled passage.\n");
    sync_counting(dir.path());
    write(dir.path(), "notes/b.md", "New passage.\n");
    let _held = SyncLock::acquire(dir.path(), Duration::ZERO)
        .expect("lock file")
        .expect("lock taken");
    let fresh = refresh_without_loading_when_busy(dir.path());
    assert!(fresh.busy);
    assert_eq!(fresh.pending, 1);
    assert_eq!(fresh.synced, 0);
    assert!(words_found(dir.path(), "new").is_empty());
}

#[cfg(test)]
fn refresh_without_loading_when_busy(root: &Path) -> Freshness {
    let mut source = Source {
        make: || {
            Err(Error::Model(
                "a busy collection must not load the model".to_owned(),
            ))
        },
        held: None,
    };
    refresh(root, &mut |_| {}, false, &mut source).expect("refresh")
}

#[test]
fn more_than_twenty_changed_files_are_not_synced_by_a_query() {
    let dir = collection();
    write(dir.path(), "notes/seed.md", "Seed passage.\n");
    sync_counting(dir.path());
    for n in 0..21 {
        write(
            dir.path(),
            &format!("notes/new{n:02}.md"),
            &format!("Fresh {n}.\n"),
        );
    }
    let fresh = refresh_without_loading(dir.path(), false);
    assert_eq!(
        fresh,
        Freshness {
            synced: 0,
            pending: 21,
            busy: false
        }
    );
    assert!(words_found(dir.path(), "fresh").is_empty());
}

#[test]
fn a_query_syncs_up_to_twenty_changed_files_first() {
    let dir = collection();
    write(dir.path(), "notes/seed.md", "Seed passage.\n");
    sync_counting(dir.path());
    for n in 0..3 {
        write(
            dir.path(),
            &format!("notes/extra{n}.md"),
            &format!("Extra {n}.\n"),
        );
    }
    let mut source = Source {
        make: || Ok(Box::new(Counting::new()) as Box<dyn Embedder>),
        held: None,
    };
    let fresh = refresh(dir.path(), &mut |_| {}, false, &mut source).expect("refresh");
    assert_eq!(
        fresh,
        Freshness {
            synced: 3,
            pending: 0,
            busy: false
        }
    );
    assert_eq!(
        words_found(dir.path(), "extra"),
        vec!["notes/extra0.md", "notes/extra1.md", "notes/extra2.md"]
    );
}

#[test]
fn a_query_does_not_re_embed_the_folder_after_a_model_change() {
    let dir = collection();
    write(dir.path(), "notes/seed.md", "Seed passage.\n");
    sync_counting(dir.path());
    let config = fs::read_to_string(dir.path().join("basamento.toml")).expect("config");
    // The template comments the model out, so the test makes it a live setting first.
    let changed = config.replace(
        "# model = \"intfloat/multilingual-e5-small\"",
        "model = \"someone/other-model\"",
    );
    assert!(
        changed.contains("\nmodel = \"someone/other-model\""),
        "the model must be a live setting: {changed}"
    );
    fs::write(dir.path().join("basamento.toml"), changed).expect("config written");
    write(dir.path(), "notes/late.md", "Late passage.\n");
    assert_eq!(
        refresh_without_loading(dir.path(), false),
        Freshness {
            synced: 0,
            pending: 1,
            busy: false
        }
    );
}

#[test]
fn no_sync_skips_the_check_altogether() {
    let dir = collection();
    write(dir.path(), "notes/seed.md", "Seed passage.\n");
    sync_counting(dir.path());
    write(dir.path(), "notes/late.md", "Late passage.\n");
    assert_eq!(
        refresh_without_loading(dir.path(), true),
        Freshness::default()
    );
    assert!(words_found(dir.path(), "late").is_empty());
}
