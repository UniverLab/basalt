//! `eval --compare` on the bilingual fixture: two environments of one folder, one of them
//! altered, and the refusals. Nothing here needs the network; the embedder is the fake one.

use std::fs;
use std::path::{Path, PathBuf};

use basamento_core::compare::{self, Report, Request};
use basamento_core::config::{self, read};
use basamento_core::embed::fake::FakeEmbedder;
use basamento_core::eval::QA_FILE;
use basamento_core::index::{index_file, index_path};
use basamento_core::init::state_dir;
use basamento_core::query::Models;
use basamento_core::sync::sync_with_in;
use basamento_core::{sync_with, Error};
use tempfile::TempDir;

#[cfg(test)]
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../basamento-core/tests/fixtures/bilingual")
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

/// The settings of the collection: the passage size given, and the environment `weak`, which
/// keeps its index in SQLite like the settings outside any environment.
#[cfg(test)]
fn settings(max_passage_chars: usize) -> String {
    format!(
        "[source]\ntype = \"local\"\nrespect_gitignore = false\n\n[chunk]\n\
         max_passage_chars = {max_passage_chars}\noverlap_chars = 200\n\n\
         [embed]\nprovider = \"onnx\"\nmodel = \"intfloat/multilingual-e5-small\"\n\n\
         [env.weak.store]\ntype = \"sqlite\"\n"
    )
}

/// A temporary copy of the fixture with the given passage size and no index yet.
#[cfg(test)]
fn collection(max_passage_chars: usize) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    copy_tree(&fixture(), dir.path());
    fs::write(
        dir.path().join("basamento.toml"),
        settings(max_passage_chars),
    )
    .expect("settings");
    dir
}

#[cfg(test)]
fn sync_local(dir: &Path) {
    sync_with(dir, &mut FakeEmbedder::new(), &mut |_| {}).expect("local sync");
}

#[cfg(test)]
fn sync_weak(dir: &Path) {
    sync_with_in(dir, Some("weak"), &mut FakeEmbedder::new(), &mut |_| {}).expect("weak sync");
}

/// Compares the settings outside any environment (`a`) with `b`, over the fixture questions.
#[cfg(test)]
fn compare_with(
    dir: &Path,
    b: Option<&str>,
    allow: bool,
    max_drop: Option<f64>,
) -> basamento_core::Result<Report> {
    let qa = fs::read_to_string(dir.join(QA_FILE)).expect("questions");
    let request = Request {
        a: None,
        b,
        qa: &qa,
        k: 5,
        max_drop,
        allow_different: allow,
    };
    let mut a_embedder = FakeEmbedder::new();
    let mut b_embedder = FakeEmbedder::new();
    let mut a_models = Models {
        embedder: Some(&mut a_embedder),
        reranker: None,
    };
    let mut b_models = Models {
        embedder: Some(&mut b_embedder),
        reranker: None,
    };
    compare::compare(dir, &request, &mut a_models, &mut b_models)
}

#[test]
fn the_same_environment_twice_gives_no_difference() {
    let dir = collection(1600);
    sync_local(dir.path());
    let report = compare_with(dir.path(), None, false, None).expect("compare");
    assert_eq!(report.questions, 10);
    assert_eq!(report.k, 5);
    assert!(report.different.is_empty());
    assert_eq!(report.difference.recall, 0.0);
    assert_eq!(report.difference.mrr, 0.0);
    assert_eq!(report.difference.ndcg, 0.0);
    assert!(report.disagreements.is_empty());
}

#[test]
fn two_environments_built_alike_give_no_difference() {
    let dir = collection(1600);
    sync_local(dir.path());
    sync_weak(dir.path());
    let report = compare_with(dir.path(), Some("weak"), false, None).expect("compare");
    assert!(report.different.is_empty());
    assert_eq!(report.difference.ndcg, 0.0);
    assert_eq!(report.b.store, "sqlite");
    assert_eq!(report.b.environment, "weak");
    assert_eq!(report.a.environment, "local");
}

#[test]
fn a_document_missing_from_one_index_is_refused_then_lowers_ndcg_when_allowed() {
    let dir = collection(1600);
    sync_local(dir.path());
    fs::remove_file(dir.path().join("notes/torno.md")).expect("remove");
    sync_weak(dir.path());
    match compare_with(dir.path(), Some("weak"), false, None) {
        Err(Error::Eval(message)) => assert!(message.contains("notes/torno.md"), "{message}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let report = compare_with(dir.path(), Some("weak"), true, None).expect("allowed");
    assert!(report
        .different
        .iter()
        .any(|line| line.contains("notes/torno.md")));
    assert!(report.difference.ndcg < 0.0, "{:?}", report.difference);
    assert!(!report.disagreements.is_empty());
}

#[test]
fn the_side_missing_a_document_never_scores_higher_for_it() {
    let dir = collection(1600);
    sync_local(dir.path());
    fs::remove_file(dir.path().join("notes/torno.md")).expect("remove");
    sync_weak(dir.path());
    let report = compare_with(dir.path(), Some("weak"), true, None).expect("allowed");
    let (a, b) = (&report.a.measures, &report.b.measures);
    assert!(b.recall <= a.recall, "recall {} vs {}", b.recall, a.recall);
    assert!(b.mrr <= a.mrr, "mrr {} vs {}", b.mrr, a.mrr);
    assert!(b.ndcg <= a.ndcg, "ndcg {} vs {}", b.ndcg, a.ndcg);
}

#[test]
fn max_drop_fails_below_the_drop_and_passes_above_it() {
    let dir = collection(1600);
    sync_local(dir.path());
    fs::remove_file(dir.path().join("notes/torno.md")).expect("remove");
    sync_weak(dir.path());
    let strict = compare_with(dir.path(), Some("weak"), true, Some(0.02)).expect("compare");
    assert!(compare::check_drop(&strict).is_err());
    let loose = compare_with(dir.path(), Some("weak"), true, Some(1.0)).expect("compare");
    assert!(compare::check_drop(&loose).is_ok());
}

#[test]
fn a_different_passage_size_is_refused() {
    let dir = collection(1600);
    sync_local(dir.path());
    fs::write(dir.path().join("basamento.toml"), settings(800)).expect("settings");
    sync_weak(dir.path());
    match compare_with(dir.path(), Some("weak"), false, None) {
        Err(Error::Eval(message)) => {
            assert!(
                message.contains("split with other passage settings"),
                "{message}"
            );
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn comparing_changes_no_index_file() {
    let dir = collection(1600);
    sync_local(dir.path());
    sync_weak(dir.path());
    let weak_index = index_file(&state_dir(dir.path(), Some("weak")));
    let before = (
        fs::read(index_path(dir.path())).expect("index"),
        fs::read(&weak_index).expect("weak index"),
    );
    compare_with(dir.path(), Some("weak"), false, None).expect("compare");
    let after = (
        fs::read(index_path(dir.path())).expect("index"),
        fs::read(&weak_index).expect("weak index"),
    );
    assert_eq!(before, after, "an index file changed");
}

#[test]
fn an_unknown_environment_is_an_error() {
    let dir = collection(1600);
    sync_local(dir.path());
    match compare_with(dir.path(), Some("staging"), false, None) {
        Err(Error::Config { message, .. }) => assert!(message.contains("weak"), "{message}"),
        other => panic!("expected a config error, got {other:?}"),
    }
}

/// The toml block of the comparison section of the usage docs: the first one after its heading.
#[cfg(test)]
fn docs_block() -> String {
    let text = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/reference/commands.md"),
    )
    .expect("usage docs");
    let section = text
        .split("### Comparing two environments")
        .nth(1)
        .expect("the comparison section");
    let block = section.split("```toml\n").nth(1).expect("a toml block");
    block
        .split("```")
        .next()
        .expect("the block's end")
        .to_owned()
}

#[test]
fn the_docs_example_is_a_valid_configuration() {
    let block = docs_block();
    read::parse(Path::new("basamento.toml"), &block).expect("the example parses");
    let dir = TempDir::new().expect("temp dir");
    fs::write(dir.path().join("basamento.toml"), &block).expect("write");
    let prod = config::load_env(dir.path(), Some("prod")).expect("prod resolves");
    assert_eq!(prod.source.kind, "s3");
    assert_eq!(prod.store.kind, "pgvector");
}

#[test]
fn the_report_reads_as_text_and_json_and_no_limit_passes() {
    let dir = collection(1600);
    sync_local(dir.path());
    sync_weak(dir.path());
    let report = compare_with(dir.path(), Some("weak"), false, None).expect("compare");
    assert!(compare::check_drop(&report).is_ok());
    let text = compare::render(&report);
    assert!(text.contains("nDCG@5"), "{text}");
    assert!(
        text.contains("No question's first 5 sources differ."),
        "{text}"
    );
    let json = compare::to_json(&report);
    assert_eq!(json["json_version"], 1);
    assert_eq!(json["a"]["environment"], "local");
    assert_eq!(json["b"]["environment"], "weak");
    assert_eq!(json["questions"], 10);
    assert!(json["difference"]["ndcg"].is_number());
    assert_eq!(json["different"].as_array().map(Vec::len), Some(0));
}

#[test]
fn the_text_report_opens_with_what_differs_when_allowed() {
    let dir = collection(1600);
    sync_local(dir.path());
    fs::write(dir.path().join("basamento.toml"), settings(800)).expect("settings");
    sync_weak(dir.path());
    let report = compare_with(dir.path(), Some("weak"), true, None).expect("allowed");
    let text = compare::render(&report);
    assert!(text.starts_with("The two indexes differ"), "{text}");
    let json = compare::to_json(&report);
    assert_eq!(json["different"].as_array().map(Vec::len), Some(1));
}

/// Runs the `basamento` binary in `dir`, with its own home folder.
#[cfg(test)]
fn cli(dir: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_basamento"))
        .args(args)
        .current_dir(dir)
        .env("BASAMENTO_HOME", dir.join(".home"))
        .output()
        .expect("run basamento")
}

#[test]
fn the_command_refuses_an_unknown_environment_before_any_model_is_loaded() {
    let dir = collection(1600);
    let out = cli(dir.path(), &["eval", "--compare", "local", "staging"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no environment named staging"), "{err}");
}

#[test]
fn compare_takes_exactly_two_names_and_max_drop_needs_it() {
    let dir = collection(1600);
    let one = cli(dir.path(), &["eval", "--compare", "local"]);
    assert_eq!(one.status.code(), Some(2));
    let drop = cli(dir.path(), &["eval", "--max-drop", "0.02"]);
    assert_eq!(drop.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&drop.stderr).contains("--compare"));
}
