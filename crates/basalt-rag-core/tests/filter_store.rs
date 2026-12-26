//! `query --where` in the store: each operator, on the words search and on the meaning search,
//! over a small index written in a temporary folder.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::expect_used,
        clippy::indexing_slicing
    )
)]

use basalt_rag_core::chunk::Passage;
use basalt_rag_core::contract::{Store as _, WordRule};
use basalt_rag_core::embed::DIMENSIONS;
use basalt_rag_core::filter::{self, Filter, Value};
use basalt_rag_core::frontmatter::Field;
use basalt_rag_core::index::{sha256_hex, Commit, Entry, FileRecord, Index};
use tempfile::TempDir;

const MODEL: &str = "model-x";
/// 2026-01-31 00:00 UTC, in nanoseconds.
const JAN_31: i64 = 1_769_817_600_000_000_000;
const DAY: i64 = 86_400_000_000_000;

fn field(name: &str, values: Vec<Value>) -> Field {
    Field {
        name: name.to_owned(),
        list: values.len() > 1,
        values,
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.to_owned())
}

/// Three files, each with one passage that says "alpha":
/// `a.md` (open, 3, rust and notes, done, dated 2026-01-31), `b.md` (closed, 10, not done,
/// modified a day before), and `c.md` (no fields at all).
fn store() -> (TempDir, Index) {
    let dir = TempDir::new().expect("temp dir");
    let mut index = Index::open(dir.path()).expect("index opens");
    let mut vector = vec![0.0_f32; DIMENSIONS];
    vector[0] = 1.0;
    let hash = sha256_hex(b"alpha");
    index
        .store_vectors(MODEL, &[(hash.as_str(), vector.as_slice())])
        .expect("vector stored");
    let files = [
        (
            "a.md",
            JAN_31,
            vec![
                field("status", vec![text("open")]),
                field("count", vec![Value::Num(3.0)]),
                field("tags", vec![text("rust"), text("notes")]),
                field("done", vec![Value::Bool(true)]),
                field("day", vec![Value::Time(i128::from(JAN_31))]),
            ],
        ),
        (
            "b.md",
            JAN_31 - DAY,
            vec![
                field("status", vec![text("closed")]),
                field("count", vec![Value::Num(10.0)]),
                field("done", vec![Value::Bool(false)]),
            ],
        ),
        ("c.md", JAN_31 - 2 * DAY, Vec::new()),
    ];
    let mut passages = Vec::new();
    let mut records = Vec::new();
    let mut fields = Vec::new();
    for (file, mtime, file_fields) in files {
        passages.push((
            Entry {
                file: file.to_owned(),
                passage: Passage {
                    heading_path: String::new(),
                    start_line: 1,
                    end_line: 1,
                    page_start: None,
                    page_end: None,
                    text: "alpha".to_owned(),
                },
                context: String::new(),
            },
            hash.clone(),
        ));
        records.push(FileRecord {
            path: file.to_owned(),
            size: 5,
            mtime_ns: mtime,
            sha256: sha256_hex(file.as_bytes()),
            skipped: None,
            fields_ok: true,
        });
        fields.push((file.to_owned(), file_fields));
    }
    index
        .apply(&Commit {
            drop_files: Vec::new(),
            passages,
            parents: Vec::new(),
            files: records,
            fields,
            model: MODEL.to_owned(),
            chunking: "where".to_owned(),
        })
        .expect("commit");
    (dir, index)
}

/// The files of the passages a filter lets through, for the words search and the meaning search.
fn files_of(index: &Index, where_text: &str) -> (Vec<String>, Vec<String>) {
    let filter: Filter = filter::parse(where_text).expect("the condition parses");
    let mut vector = vec![0.0_f32; DIMENSIONS];
    vector[0] = 1.0;
    let words = index
        .search_words("alpha", WordRule::EveryWord, &filter, 10)
        .expect("words");
    let meaning = index.search_vector(&vector, &filter, 10).expect("meaning");
    (names(index, &words), names(index, &meaning))
}

fn names(index: &Index, ids: &[i64]) -> Vec<String> {
    let mut files: Vec<String> = index
        .passages(ids)
        .expect("passages")
        .into_iter()
        .map(|found| found.entry.file)
        .collect();
    files.sort();
    files
}

/// Checks one condition: the same files come back from both searches.
fn only(index: &Index, where_text: &str, expected: &[&str]) {
    let (words, meaning) = files_of(index, where_text);
    let expected: Vec<String> = expected.iter().map(|f| (*f).to_owned()).collect();
    assert_eq!(words, expected, "words search for {where_text}");
    assert_eq!(meaning, expected, "meaning search for {where_text}");
}

#[test]
fn built_in_conditions_filter_by_path_extension_and_date() {
    let (_dir, index) = store();
    only(&index, "path = \"a.md\"", &["a.md"]);
    only(&index, "path ~ \"*.md\"", &["a.md", "b.md", "c.md"]);
    only(&index, "ext = txt", &[]);
    only(&index, "modified >= 2026-01-31", &["a.md"]);
    only(&index, "modified <= 2026-01-30", &["b.md", "c.md"]);
}

#[test]
fn text_fields_match_with_equal_and_not_equal() {
    let (_dir, index) = store();
    only(&index, "status = \"open\"", &["a.md"]);
    only(&index, "status = open", &["a.md"]);
    only(&index, "status != \"open\"", &["b.md"]);
    only(&index, "status = \"Open\"", &[]);
}

#[test]
fn numbers_compare_and_a_document_without_the_field_never_matches() {
    let (_dir, index) = store();
    only(&index, "count >= 5", &["b.md"]);
    only(&index, "count <= 3", &["a.md"]);
    only(&index, "count != 3", &["b.md"]);
    only(&index, "count = 10", &["b.md"]);
}

#[test]
fn booleans_match_only_booleans() {
    let (_dir, index) = store();
    only(&index, "done = true", &["a.md"]);
    only(&index, "done != true", &["b.md"]);
    only(&index, "done = \"true\"", &[]);
}

#[test]
fn lists_match_by_has_and_never_by_equal() {
    let (_dir, index) = store();
    only(&index, "tags has \"rust\"", &["a.md"]);
    only(&index, "tags has \"python\"", &[]);
    only(&index, "tags = \"rust\"", &[]);
    only(&index, "tags != \"rust\"", &[]);
}

#[test]
fn dates_in_documents_compare_by_their_day() {
    let (_dir, index) = store();
    only(&index, "day = 2026-01-31", &["a.md"]);
    only(&index, "day >= 2026-01-31T00:00:00Z", &["a.md"]);
    only(&index, "day >= 2026-02-01", &[]);
}

#[test]
fn a_field_no_document_has_gives_no_results() {
    let (_dir, index) = store();
    only(&index, "meta.missing = \"x\"", &[]);
    assert!(!index.field_exists("missing").expect("checked"));
    assert!(index.field_exists("status").expect("checked"));
}

#[test]
fn several_conditions_must_all_hold() {
    let (_dir, index) = store();
    only(
        &index,
        "status = \"open\" and count <= 3 and tags has \"notes\"",
        &["a.md"],
    );
    only(&index, "status = \"open\" and count >= 5", &[]);
}

#[test]
fn names_and_values_that_look_like_sql_are_only_data() {
    let (_dir, index) = store();
    only(&index, "status = \"x'; DROP TABLE passages; --\"", &[]);
    only(&index, "path = \"a.md\" and status = \"open\"", &["a.md"]);
    assert_eq!(index.counts().expect("counts").passages, 3);
}

#[test]
fn the_unreadable_block_counts_and_its_file_has_no_fields() {
    let (_dir, mut index) = store();
    let record = FileRecord {
        path: "bad.md".to_owned(),
        size: 1,
        mtime_ns: 1,
        sha256: sha256_hex(b"bad"),
        skipped: None,
        fields_ok: false,
    };
    index
        .apply(&Commit {
            drop_files: Vec::new(),
            passages: Vec::new(),
            parents: Vec::new(),
            files: vec![record],
            fields: vec![("bad.md".to_owned(), Vec::new())],
            model: MODEL.to_owned(),
            chunking: "where".to_owned(),
        })
        .expect("commit");
    assert_eq!(index.unreadable_count().expect("count"), 1);
}
