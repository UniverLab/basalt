//! The index file: what is stored, found and refused, in temporary folders.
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

use basamento_core::chunk::Passage;
use basamento_core::contract::{Store as _, WordRule};
use basamento_core::embed::DIMENSIONS;
use basamento_core::filter::Filter;
use basamento_core::index::{index_path, sha256_hex, Commit, Entry, FileRecord, Index};
use basamento_core::migrate::Layout;
use basamento_core::Error;
use tempfile::TempDir;

fn entry(file: &str, text: &str, start: usize) -> Entry {
    Entry {
        file: file.to_owned(),
        passage: Passage {
            heading_path: "Lab > Setup".to_owned(),
            start_line: start,
            end_line: start + 2,
            page_start: None,
            page_end: None,
            text: text.to_owned(),
        },
        context: String::new(),
    }
}

/// A vector with a single 1.0 at `axis`, so distances between them are easy to reason about.
#[cfg(test)]
fn axis(axis: usize) -> Vec<f32> {
    (0..DIMENSIONS)
        .map(|i| if i == axis { 1.0 } else { 0.0 })
        .collect()
}

#[test]
fn open_creates_the_index_file_in_the_dot_folder() {
    let dir = TempDir::new().expect("temp dir");
    Index::open(dir.path()).expect("index opens");
    assert!(index_path(dir.path()).is_file());
}

#[test]
fn open_fails_with_an_io_error_when_the_folder_cannot_be_created() {
    let dir = TempDir::new().expect("temp dir");
    // A file where the `.basamento` folder must go: the folder cannot be created.
    fs::write(dir.path().join(".basamento"), "in the way").expect("blocker written");
    let Err(err) = Index::open(dir.path()) else {
        panic!("open must fail");
    };
    match err {
        Error::Io { path, .. } => assert_eq!(path, dir.path().join(".basamento")),
        other => panic!("expected an Io error, got {other:?}"),
    }
}

#[test]
fn open_existing_without_an_index_says_so_and_creates_nothing() {
    let dir = TempDir::new().expect("temp dir");
    let Err(err) = Index::open_existing(dir.path()) else {
        panic!("there is no index yet, so opening must fail");
    };
    assert!(
        err.to_string().contains("there is no index yet"),
        "message: {err}"
    );
    assert!(!index_path(dir.path()).exists());
}

#[test]
fn open_existing_reads_the_passages_that_were_stored() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    index
        .replace_all(
            &[entry("a.md", "The gearbox needs oil.", 4)],
            &[axis(0)],
            "m",
        )
        .expect("stored");
    drop(index);
    let reopened = Index::open_existing(dir.path()).expect("index exists");
    let hits = reopened.search("gearbox", 5).expect("search runs");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.file, "a.md");
    assert_eq!(hits[0].entry.passage.start_line, 4);
    assert_eq!(hits[0].entry.passage.end_line, 6);
    assert_eq!(hits[0].entry.passage.heading_path, "Lab > Setup");
}

#[test]
fn replace_all_swaps_the_old_passages_for_the_new_ones() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    index
        .replace_all(&[entry("a.md", "alpha lathe", 1)], &[axis(0)], "m")
        .expect("first build");
    index
        .replace_all(&[entry("b.md", "beta mill", 1)], &[axis(1)], "m")
        .expect("second build");
    assert!(index.search("alpha", 5).expect("search").is_empty());
    let hits = index.search("beta", 5).expect("search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.file, "b.md");
}

#[test]
fn replace_all_refuses_a_different_number_of_vectors_and_keeps_the_old_index() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    index
        .replace_all(&[entry("a.md", "alpha lathe", 1)], &[axis(0)], "m")
        .expect("first build");
    let err = index
        .replace_all(
            &[entry("b.md", "beta", 1), entry("c.md", "gamma", 1)],
            &[axis(1)],
            "other",
        )
        .expect_err("mismatch refused");
    assert!(
        err.to_string().contains("2 passages but 1 vectors"),
        "message: {err}"
    );
    let hits = index.search("alpha", 5).expect("search");
    assert_eq!(hits.len(), 1, "the previous index must still be there");
    assert_eq!(index.stored_model().expect("model"), Some("m".to_owned()));
}

#[test]
fn search_returns_at_most_the_limit_and_nothing_for_a_missing_word() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    let entries = [
        entry("a.md", "gearbox one", 1),
        entry("b.md", "gearbox two", 1),
        entry("c.md", "gearbox three", 1),
    ];
    let vectors = [axis(0), axis(1), axis(2)];
    index.replace_all(&entries, &vectors, "m").expect("stored");
    assert_eq!(index.search("gearbox", 2).expect("search").len(), 2);
    assert!(index.search("flywheel", 5).expect("search").is_empty());
}

#[test]
fn nearest_puts_the_closest_vector_first() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    index
        .replace_all(
            &[entry("a.md", "first", 1), entry("b.md", "second", 1)],
            &[axis(0), axis(1)],
            "m",
        )
        .expect("stored");
    let first = index.search("first", 1).expect("search")[0].id;
    let second = index.search("second", 1).expect("search")[0].id;
    assert_eq!(index.nearest(&axis(1), 1).expect("nearest"), vec![second]);
    assert_eq!(index.nearest(&axis(0), 2).expect("nearest")[0], first);
}

#[test]
fn passages_come_back_in_the_order_asked_and_unknown_ids_fail() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    index
        .replace_all(
            &[entry("a.md", "first", 1), entry("b.md", "second", 9)],
            &[axis(0), axis(1)],
            "m",
        )
        .expect("stored");
    let first = index.search("first", 1).expect("search")[0].id;
    let second = index.search("second", 1).expect("search")[0].id;
    let found = index.passages(&[second, first]).expect("passages");
    assert_eq!(found[0].entry.file, "b.md");
    assert_eq!(found[0].entry.passage.start_line, 9);
    assert_eq!(found[1].entry.file, "a.md");
    assert!(index.passages(&[first, 9_999]).is_err());
}

#[test]
fn stored_model_is_none_until_a_build_records_one() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    assert_eq!(index.stored_model().expect("model"), None);
    index
        .replace_all(&[], &[], "intfloat/multilingual-e5-small")
        .expect("empty build");
    assert_eq!(
        index.stored_model().expect("model"),
        Some("intfloat/multilingual-e5-small".to_owned())
    );
}

#[test]
fn open_read_only_creates_nothing_and_fails_without_an_index() {
    let dir = TempDir::new().expect("temp dir");
    assert!(Index::open_read_only(dir.path()).is_err());
    assert!(
        !dir.path().join(".basamento").exists(),
        "no folder is created"
    );
}

#[test]
fn empty_files_lists_read_files_without_passages_and_the_chunking_is_stored() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    let text = "hello";
    let hash = sha256_hex(text.as_bytes());
    index
        .store_vectors("model-x", &[(hash.as_str(), axis(0).as_slice())])
        .expect("vector stored");
    let record = |path: &str, skipped: Option<&str>| FileRecord {
        path: path.to_owned(),
        size: 1,
        mtime_ns: 1,
        sha256: String::new(),
        skipped: skipped.map(str::to_owned),
        fields_ok: true,
    };
    index
        .commit(&Commit {
            drop_files: Vec::new(),
            passages: vec![(entry("a.md", text, 1), hash)],
            parents: Vec::new(),
            files: vec![
                record("a.md", None),
                record("blank.md", None),
                record("scan.pdf", Some("scanned: no text layer")),
            ],
            fields: Vec::new(),
            model: "model-x".to_owned(),
            chunking: "max_passage_chars=1600;overlap_chars=200".to_owned(),
        })
        .expect("commit");

    let read = Index::open_read_only(dir.path()).expect("opens read only");
    assert_eq!(read.empty_files().expect("empty files"), vec!["blank.md"]);
    assert_eq!(
        read.chunking().expect("chunking").as_deref(),
        Some("max_passage_chars=1600;overlap_chars=200")
    );
    assert_eq!(read.layout().expect("layout"), Layout::Current);
}

/// A parent of two passages of one section, with the lines and text the parent holds.
fn parent_entry(file: &str, text: &str, lines: (usize, usize)) -> Entry {
    Entry {
        file: file.to_owned(),
        passage: Passage {
            heading_path: "Lab > Setup".to_owned(),
            start_line: lines.0,
            end_line: lines.1,
            page_start: None,
            page_end: None,
            text: text.to_owned(),
        },
        context: String::new(),
    }
}

#[test]
fn parents_link_their_passages_and_passages_without_one_have_none() {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("opens");
    let first = entry("a.md", "first part", 1);
    let second = entry("a.md", "second part", 4);
    let lone = entry("b.md", "alone", 1);
    let hashes = [
        sha256_hex(first.passage.text.as_bytes()),
        sha256_hex(second.passage.text.as_bytes()),
        sha256_hex(lone.passage.text.as_bytes()),
    ];
    index
        .store_vectors(
            "model-x",
            &[
                (hashes[0].as_str(), axis(0).as_slice()),
                (hashes[1].as_str(), axis(1).as_slice()),
                (hashes[2].as_str(), axis(2).as_slice()),
            ],
        )
        .expect("vectors");
    let whole = parent_entry("a.md", "first part\n\nsecond part", (1, 5));
    index
        .commit(&Commit {
            drop_files: Vec::new(),
            passages: vec![
                (first, hashes[0].clone()),
                (second, hashes[1].clone()),
                (lone, hashes[2].clone()),
            ],
            parents: vec![(whole, vec![0, 1])],
            files: Vec::new(),
            fields: Vec::new(),
            model: "model-x".to_owned(),
            chunking: "max_passage_chars=1600;overlap_chars=200;parent=true".to_owned(),
        })
        .expect("commit");

    let ids = index
        .search_words("part", WordRule::EveryWord, &Filter::default(), 10)
        .expect("search");
    let parents = index.parent_ids(&ids).expect("parent ids");
    assert_eq!(parents.len(), 2);
    assert!(parents.iter().all(Option::is_some));
    let found = index
        .parents(&[parents[0].expect("parent")])
        .expect("parent");
    assert_eq!(found[0].entry.passage.text, "first part\n\nsecond part");
    assert_eq!(
        (
            found[0].entry.passage.start_line,
            found[0].entry.passage.end_line
        ),
        (1, 5)
    );
    let lone_id = index
        .search_words("alone", WordRule::EveryWord, &Filter::default(), 10)
        .expect("search")[0];
    assert_eq!(
        index.parent_ids(&[lone_id]).expect("parent ids"),
        vec![None]
    );
}
