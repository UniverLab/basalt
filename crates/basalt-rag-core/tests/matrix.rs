//! `eval --matrix` on the bilingual fixture: counts, refusals, resume, the weak warning and
//! `--write`, with the fake embedder and temporary collections.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::Embedder;
use basalt_rag_core::eval::QA_FILE;
use basalt_rag_core::matrix::grid::{self, Setting};
use basalt_rag_core::matrix::record::{self, Record};
use basalt_rag_core::matrix::table::{self, render};
use basalt_rag_core::matrix::write::write_winner;
use basalt_rag_core::matrix::{plan, run, Deps, Outcome, Plan, Row, LIMIT};
use basalt_rag_core::rerank::Reranker;
use basalt_rag_core::{sync_with, Config};
use tempfile::TempDir;
use toml::Value;

#[cfg(test)]
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bilingual")
}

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

fn matrix(entries: &[(&str, Vec<Value>)]) -> BTreeMap<String, Vec<Value>> {
    entries
        .iter()
        .map(|(key, values)| ((*key).to_owned(), values.clone()))
        .collect()
}

fn text(value: &str) -> Value {
    Value::String(value.to_owned())
}

fn no_reranker(
    _: &basalt_rag_core::config::Retrieve,
) -> basalt_rag_core::Result<Option<Box<dyn Reranker>>> {
    Ok(None)
}

#[test]
fn a_matrix_lists_every_valid_combination() {
    let dir = synced();
    let qa = qa_text(dir.path());
    let values = matrix(&[
        ("chunk.strategy", vec![text("markdown"), text("fixed")]),
        ("retrieve.top_k", vec![Value::Integer(3), Value::Integer(5)]),
    ]);
    let plan = plan(dir.path(), None, &qa, &values, None).expect("plan");
    assert_eq!(plan.grid.valid.len(), 4);
    assert!(plan.grid.invalid.is_empty());
    assert_eq!(plan.chunk_sets, 2);
    assert_eq!(plan.embed_sets, 1);
}

#[test]
fn an_invalid_combination_is_named_with_its_reason() {
    let dir = synced();
    let qa = qa_text(dir.path());
    // A semantic threshold only means something with `strategy = "semantic"`.
    let values = matrix(&[("chunk.semantic_threshold", vec![Value::Float(0.5)])]);
    let plan = plan(dir.path(), None, &qa, &values, None).expect("plan");
    assert!(plan.grid.valid.is_empty());
    assert_eq!(plan.grid.invalid.len(), 1);
    let reason = plan.grid.invalid[0].reason.clone();
    assert!(!reason.is_empty());
    assert!(reason.contains("semantic_threshold"), "{reason}");
}

#[test]
fn more_than_the_limit_needs_max_combinations() {
    let dir = synced();
    let qa = qa_text(dir.path());
    let sizes: Vec<Value> = (0..=LIMIT)
        .map(|n| Value::Integer(1000 + i64::try_from(n).unwrap_or(0)))
        .collect();
    let values = matrix(&[("chunk.max_passage_chars", sizes)]);
    assert!(plan(dir.path(), None, &qa, &values, None).is_err());
    let plan = plan(dir.path(), None, &qa, &values, Some(LIMIT + 1)).expect("plan");
    assert_eq!(plan.grid.valid.len() + plan.grid.invalid.len(), LIMIT + 1);
}

#[test]
fn a_matrix_with_fewer_than_thirty_questions_is_weak() {
    let dir = synced();
    let qa = qa_text(dir.path());
    let values = matrix(&[("retrieve.top_k", vec![Value::Integer(3)])]);
    let plan = plan(dir.path(), None, &qa, &values, None).expect("plan");
    let mut progress = |_: basalt_rag_core::Progress| {};
    let mut embed =
        |_: &basalt_rag_core::config::Embed| -> basalt_rag_core::Result<Box<dyn Embedder>> {
            Ok(Box::new(FakeEmbedder::new()))
        };
    let mut rerank = no_reranker;
    let deps = Deps {
        embedder: &mut embed,
        reranker: &mut rerank,
        progress: &mut progress,
        assume_yes: true,
        approve: &mut |_| basalt_rag_core::prompt::Answer::NoTerminal,
    };
    let outcome = run(dir.path(), None, &plan, 5, deps).expect("run");
    assert!(outcome.weak);
    assert!(render(&outcome).contains("weak comparison: 10 questions, at least 30"));
    assert_eq!(outcome.rows.len(), 1);
    assert_eq!(outcome.winner, Some(0));
}

/// A plan of one combination, and the folder its records go in.
#[cfg(test)]
fn one_combination(root: &Path, qa: &str) -> (Plan, PathBuf) {
    let values = matrix(&[("retrieve.top_k", vec![Value::Integer(4)])]);
    let plan = plan(root, None, qa, &values, None).expect("plan");
    let folder = root.join(".basalt/matrix").join(&plan.hash);
    (plan, folder)
}

#[test]
fn an_interrupted_matrix_continues_from_its_records() {
    let dir = synced();
    let qa = qa_text(dir.path());
    let (plan, folder) = one_combination(dir.path(), &qa);
    fs::create_dir_all(&folder).expect("folder");
    let answered = 10;
    record::append(
        &folder,
        &Record {
            settings: grid::label(&plan.grid.valid[0].settings),
            recall: 0.5,
            mrr: 0.5,
            ndcg: 0.25,
            per_question: vec![0.25; answered],
            times: vec![1.0, 2.0, 3.0],
            passages: 7,
            index_bytes: 4096,
        },
    )
    .expect("record");
    // The embedder must not be needed: the only combination is already recorded.
    let mut progress = |_: basalt_rag_core::Progress| {};
    let mut embed =
        |_: &basalt_rag_core::config::Embed| -> basalt_rag_core::Result<Box<dyn Embedder>> {
            panic!("a recorded combination must not be built again")
        };
    let mut rerank = no_reranker;
    let deps = Deps {
        embedder: &mut embed,
        reranker: &mut rerank,
        progress: &mut progress,
        assume_yes: true,
        approve: &mut |_| basalt_rag_core::prompt::Answer::NoTerminal,
    };
    let outcome = run(dir.path(), None, &plan, 4, deps).expect("run");
    assert_eq!(outcome.rows[0].ndcg, 0.25);
    assert_eq!(outcome.rows[0].passages, 7);
    assert!(
        !folder.exists(),
        "the folder is removed when the matrix completes"
    );
}

#[test]
fn write_keeps_the_comments_and_the_other_settings() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("basalt.toml");
    fs::write(
        &path,
        "# keep this comment\n[chunk]\nmax_passage_chars = 1600 # size\noverlap_chars = 200\n",
    )
    .expect("write");
    let winner: Vec<Setting> = vec![("chunk.max_passage_chars".to_owned(), Value::Integer(800))];
    write_winner(&path, &winner).expect("write winner");
    let saved = fs::read_to_string(&path).expect("read");
    assert!(saved.contains("# keep this comment"), "{saved}");
    assert!(saved.contains("max_passage_chars = 800 # size"), "{saved}");
    assert!(saved.contains("overlap_chars = 200"), "{saved}");
    let read: Config = basalt_rag_core::config::load(dir.path()).expect("still readable");
    assert_eq!(read.chunk.max_passage_chars, 800);
}

#[test]
fn the_json_names_the_winner_and_the_weak_comparison() {
    let row = Row {
        settings: vec![("chunk.strategy".to_owned(), text("fixed"))],
        label: "chunk.strategy=fixed".to_owned(),
        recall: 1.0,
        mrr: 0.5,
        ndcg: 0.75,
        interval: (0.0, 0.1),
        tied: true,
        p50_ms: Some(12.0),
        p95_ms: Some(20.0),
        passages: 9,
        index_bytes: 2048,
    };
    let outcome = Outcome {
        k: 5,
        questions: 10,
        weak: true,
        invalid: Vec::new(),
        rows: vec![row],
        winner: Some(0),
    };
    let json = table::to_json(&outcome);
    assert_eq!(json["json_version"], 1);
    assert_eq!(json["k"], 5);
    assert_eq!(json["questions"], 10);
    assert_eq!(json["weak"], true);
    let combination = &json["combinations"][0];
    assert_eq!(combination["settings"], "chunk.strategy=fixed");
    assert_eq!(combination["tied"], true);
    assert_eq!(combination["winner"], true);
    assert_eq!(combination["passages"], 9);
    assert!(render(&outcome).contains("weak comparison: 10 questions"));
}
