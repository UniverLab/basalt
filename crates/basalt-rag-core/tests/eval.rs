//! `eval` on the bilingual fixture: counts, determinism, no sync, refusals.

use std::fs;
use std::path::{Path, PathBuf};

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::eval::{self, QA_FILE};
use basalt_rag_core::index::index_path;
use basalt_rag_core::{sync_with, Error};
use tempfile::TempDir;

#[cfg(test)]
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bilingual")
}

/// Copies a folder tree, so each test works on its own temporary collection.
#[cfg(test)]
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("folder");
    for entry in fs::read_dir(from).expect("fixture folder") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy");
        }
    }
}

/// A temporary copy of the fixture, synced with the fake embedder.
#[cfg(test)]
fn synced() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    copy_tree(&fixture(), dir.path());
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    dir
}

#[cfg(test)]
fn qa_text(dir: &Path) -> String {
    fs::read_to_string(dir.join(QA_FILE)).expect("questions")
}

#[test]
fn the_fixture_has_ten_questions_one_of_them_unindexed() {
    let dir = synced();
    let report = eval::run(
        dir.path(),
        &qa_text(dir.path()),
        5,
        &mut FakeEmbedder::new(),
    )
    .expect("eval");
    assert_eq!(report.questions, 10);
    assert_eq!(report.unindexed, 1);
    assert_eq!(report.answered, 9);
    assert_eq!(report.k, 5);
    assert_eq!(report.model, basalt_rag_core::embed::MODEL_ID);
    assert_eq!(report.pending, 0);
    assert_eq!(report.modes.len(), 3);
}

#[test]
fn the_same_questions_over_the_same_index_give_identical_numbers() {
    let dir = synced();
    let qa = qa_text(dir.path());
    let first = eval::run(dir.path(), &qa, 5, &mut FakeEmbedder::new()).expect("first");
    let second = eval::run(dir.path(), &qa, 5, &mut FakeEmbedder::new()).expect("second");
    assert_eq!(first, second);
}

#[test]
fn a_unique_word_question_is_found_first_by_words() {
    let dir = synced();
    // "spindle" and "slips" appear together only in notes/lathe.md.
    let qa =
        "{\"query\": \"spindle slips\", \"expected_sources\": [{\"path\": \"notes/lathe.md\"}]}\n";
    let report = eval::run(dir.path(), qa, 5, &mut FakeEmbedder::new()).expect("eval");
    let words = &report.modes[0];
    assert_eq!(words.name, "words");
    assert!(
        (words.recall - 1.0).abs() < 1e-12,
        "recall {}",
        words.recall
    );
    assert!((words.mrr - 1.0).abs() < 1e-12, "mrr {}", words.mrr);
}

#[test]
fn a_question_with_where_is_searched_only_where_it_allows() {
    let dir = synced();
    // The answer is in notes/lathe.md, but the question only allows other/**: nothing is found.
    let qa = "{\"query\": \"spindle slips\", \"where\": \"path ~ \\\"other/**\\\"\", \
              \"expected_sources\": [{\"path\": \"notes/lathe.md\"}]}\n";
    let report = eval::run(dir.path(), qa, 5, &mut FakeEmbedder::new()).expect("eval");
    assert_eq!(report.answered, 1);
    assert!(
        report.modes[0].recall.abs() < 1e-12,
        "{}",
        report.modes[0].recall
    );
}

#[test]
fn a_where_that_cannot_be_read_is_refused_by_eval() {
    let dir = synced();
    let qa = "{\"query\": \"ok\", \"where\": \"a\\\"b = 1\", \"expected_sources\": []}\n";
    let Err(err) = eval::run(dir.path(), qa, 5, &mut FakeEmbedder::new()) else {
        panic!("a bad condition must fail");
    };
    assert!(matches!(err, Error::BadFilter { .. }), "{err:?}");
}

#[test]
fn eval_changes_nothing_and_says_when_files_are_pending() {
    let dir = synced();
    let before = fs::read(index_path(dir.path())).expect("index bytes");
    let qa = qa_text(dir.path());
    eval::run(dir.path(), &qa, 5, &mut FakeEmbedder::new()).expect("eval");
    assert_eq!(
        fs::read(index_path(dir.path())).expect("index bytes"),
        before
    );

    fs::write(
        dir.path().join("notes/lathe.md"),
        "# Lathe\n\nA new note with more text than before.\n",
    )
    .expect("edit");
    let report = eval::run(dir.path(), &qa, 5, &mut FakeEmbedder::new()).expect("eval");
    assert_eq!(report.pending, 1);
    assert_eq!(
        fs::read(index_path(dir.path())).expect("index bytes"),
        before
    );
    assert!(eval::render(&report, false).contains("1 file changed and not in the index yet"));
}

#[test]
fn a_bad_line_is_refused_with_its_number() {
    let dir = synced();
    let qa = "{\"query\": \"ok\", \"expected_sources\": []}\nnot json\n";
    let Err(err) = eval::run(dir.path(), qa, 5, &mut FakeEmbedder::new()) else {
        panic!("a bad line must fail");
    };
    match err {
        Error::Eval(message) => assert!(message.contains("line 2"), "{message}"),
        other => panic!("expected an Eval error, got {other:?}"),
    }
}

#[test]
fn a_recall_below_the_minimum_is_refused() {
    let dir = synced();
    let report = eval::run(
        dir.path(),
        &qa_text(dir.path()),
        5,
        &mut FakeEmbedder::new(),
    )
    .expect("eval");
    eval::require_recall(&report, 0.0).expect("zero is always met");
    let Err(err) = eval::require_recall(&report, 1.01) else {
        panic!("an unreachable minimum must fail");
    };
    assert_eq!(err.code(), "eval");
}

#[test]
fn a_missed_question_is_listed_with_what_came_instead() {
    let dir = synced();
    let qa = "{\"query\": \"how often do I check the balance\", \"expected_sources\": [{\"path\": \"notes/torno.md\"}]}\n";
    let report = eval::run(dir.path(), qa, 1, &mut FakeEmbedder::new()).expect("eval");
    assert_eq!(report.failures.len(), 1);
    assert_eq!(
        report.failures[0].missing,
        vec!["notes/torno.md".to_owned()]
    );
    assert_eq!(report.failures[0].got.len(), 1);
    let text = eval::render(&report, true);
    assert!(text.contains("missing: notes/torno.md"), "{text}");
    assert!(text.contains("got: notes/"), "{text}");
    assert!(!eval::render(&report, false).contains("missing:"));
}

#[test]
fn k_is_the_cutoff_the_report_names() {
    let dir = synced();
    let report = eval::run(
        dir.path(),
        &qa_text(dir.path()),
        3,
        &mut FakeEmbedder::new(),
    )
    .expect("eval");
    assert_eq!(report.k, 3);
    assert!(eval::render(&report, false).contains("recall@3"));
}

#[test]
fn min_recall_is_not_checked_when_no_question_is_answered() {
    let dir = synced();
    let qa = "{\"query\": \"old procedure\", \"expected_sources\": [{\"path\": \"notes/missing.md\"}]}\n";
    let report = eval::run(dir.path(), qa, 5, &mut FakeEmbedder::new()).expect("eval");
    assert_eq!(report.answered, 0);
    let Err(err) = eval::require_recall(&report, 0.0) else {
        panic!("nothing answered must not pass a minimum");
    };
    assert_eq!(err.code(), "eval");
}

#[test]
fn the_json_document_carries_the_same_counts() {
    let dir = synced();
    let report = eval::run(
        dir.path(),
        &qa_text(dir.path()),
        5,
        &mut FakeEmbedder::new(),
    )
    .expect("eval");
    let value = eval::to_json(&report);
    assert_eq!(value["json_version"], eval::JSON_VERSION);
    assert_eq!(value["questions"], 10);
    assert_eq!(value["answered"], 9);
    assert_eq!(value["not_in_index"], 1);
    assert_eq!(value["modes"][2]["name"], "hybrid");
}
