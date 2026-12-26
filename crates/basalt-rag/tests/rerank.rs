//! The second pass on the bilingual fixture, with the fake reranker. No model is downloaded
//! or loaded; temporary folders only.

use std::fs;
use std::path::Path;

use basalt_rag::mcp::tools::{self, SearchParams};
use basalt_rag_core::collections::init_collection;
use basalt_rag_core::config;
use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::fetch::models_dir;
use basalt_rag_core::embed::EmbedderSource;
use basalt_rag_core::eval::{self, QA_FILE};
use basalt_rag_core::filter::Filter;
use basalt_rag_core::query::{query_with, Hit, Mode, Models};
use basalt_rag_core::registry::Registry;
use basalt_rag_core::rerank::onnx::{assemble, Specials, MAX_TOKENS, QUESTION_MAX};
use basalt_rag_core::rerank::{self, fake::FakeReranker, Reranker, MODEL_NAME, NONE, RERANKERS};
use basalt_rag_core::sync_with;
use basalt_rag_core::Progress;
use tempfile::TempDir;

#[cfg(test)]
fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../basalt-rag-core/tests/fixtures/bilingual")
}

#[cfg(test)]
/// Copies a folder tree.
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

/// A temporary copy of the fixture, with `extra` appended to its `basalt.toml`. Not synced.
#[cfg(test)]
fn copied(extra: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    copy_tree(&fixture(), dir.path());
    let config = dir.path().join("basalt.toml");
    let mut text = fs::read_to_string(&config).expect("config");
    text.push_str(extra);
    fs::write(&config, text).expect("config");
    dir
}

/// Like [`copied`], and synced with the fake embedder.
#[cfg(test)]
fn collection(extra: &str) -> TempDir {
    let dir = copied(extra);
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    dir
}

#[cfg(test)]
/// The config that turns the second pass on, with `more` lines under `[retrieve]`.
fn on(more: &str) -> String {
    format!("\n[retrieve]\nrerank = \"{MODEL_NAME}\"\n{more}")
}

#[cfg(test)]
fn search(dir: &Path, text: &str, reranker: Option<&dyn Reranker>) -> Vec<Hit> {
    let mut embedder = FakeEmbedder::new();
    let models = Models {
        embedder: Some(&mut embedder),
        reranker,
    };
    query_with(dir, None, text, Mode::Hybrid, &Filter::default(), 5, models).expect("search")
}

#[cfg(test)]
fn paths(hits: &[Hit]) -> Vec<String> {
    hits.iter()
        .map(|hit| format!("{}:{}", hit.entry.file, hit.entry.passage.start_line))
        .collect()
}

#[test]
fn none_is_the_default_and_loads_nothing() {
    let dir = collection("");
    let retrieve = config::load(dir.path()).expect("config").retrieve;
    assert_eq!(retrieve.rerank, NONE);
    assert_eq!(retrieve.rerank_candidates, 50);
    let loaded =
        rerank::for_command(dir.path(), &retrieve, false, &mut |_: Progress| {}).expect("no error");
    assert!(loaded.is_none());
    assert_eq!(RERANKERS, &[NONE, MODEL_NAME]);
}

#[test]
fn the_second_pass_gives_every_hit_its_score_and_previous_place_in_order() {
    let dir = collection(&on(""));
    let fake = FakeReranker::new();
    let hits = search(dir.path(), "spindle slips", Some(&fake));
    assert!(!hits.is_empty());
    let marks: Vec<_> = hits.iter().map(|hit| hit.rerank.expect("rerank")).collect();
    for pair in marks.windows(2) {
        assert!(pair[0].score >= pair[1].score, "highest score first");
        if pair[0].score == pair[1].score {
            assert!(
                pair[0].previous < pair[1].previous,
                "a tie keeps the previous order"
            );
        }
    }
}

#[test]
fn without_the_second_pass_no_hit_has_a_score() {
    let dir = collection(&on(""));
    let hits = search(dir.path(), "spindle slips", None);
    assert!(hits.iter().all(|hit| hit.rerank.is_none()));
}

#[test]
fn the_same_question_over_the_same_index_gives_the_same_order() {
    let dir = collection(&on(""));
    let first = search(dir.path(), "gearbox oil", Some(&FakeReranker::new()));
    let second = search(dir.path(), "gearbox oil", Some(&FakeReranker::new()));
    assert_eq!(paths(&first), paths(&second));
    assert!(!first.is_empty());
}

#[test]
fn candidates_must_be_from_five_to_two_hundred() {
    let four = copied(&on("rerank_candidates = 4\n"));
    assert!(config::load(four.path()).is_err());
    let too_many = copied(&on("rerank_candidates = 201\n"));
    assert!(config::load(too_many.path()).is_err());
    let five = copied(&on("rerank_candidates = 5\n"));
    let kept = config::load(five.path()).expect("5 is fine");
    assert_eq!(kept.retrieve.rerank_candidates, 5);
}

#[test]
fn a_question_over_the_limit_is_cut_to_256_tokens_and_a_passage_to_the_room_left() {
    let question: Vec<u32> = (0..300).collect();
    let specials = Specials {
        start: 0,
        end: 2,
        pad: 1,
    };
    let pair = assemble(&question, &[7, 8], specials);
    assert_eq!(pair.ids[0], 0);
    assert_eq!(pair.ids.len(), 1 + QUESTION_MAX + 2 + 2 + 1);
    assert_eq!(pair.ids[QUESTION_MAX + 1], 2, "the question ends with </s>");
    assert_eq!(
        pair.ids[QUESTION_MAX + 2],
        2,
        "a second </s> joins the passage"
    );
    assert!(pair.types.iter().all(|&kind| kind == 0), "one segment");
    let long: Vec<u32> = (0..600).collect();
    let short = assemble(&[1, 2, 3], &long, specials);
    assert_eq!(short.ids.len(), MAX_TOKENS);
}

#[test]
fn the_fake_reranker_reads_passages_of_the_fused_results() {
    let dir = collection(&on(""));
    let fake = FakeReranker::new();
    let hits = search(dir.path(), "gearbox oil", Some(&fake));
    assert!(!fake.seen().is_empty(), "the second pass read passages");
    assert!(hits.len() <= 5);
}

#[test]
fn rerank_candidates_decides_how_many_results_are_read() {
    let dir = copied(&on("rerank_candidates = 60\n"));
    for index in 0..120 {
        let note = format!("Gearbox oil note number {index}.\n");
        fs::write(
            dir.path().join("notes").join(format!("many{index}.md")),
            note,
        )
        .expect("note");
    }
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    // Words alone: its pool is the candidate count, so 60 results must all be read.
    let fake = FakeReranker::new();
    let models = Models {
        embedder: None,
        reranker: Some(&fake as &dyn Reranker),
    };
    let hits = query_with(
        dir.path(),
        None,
        "gearbox oil",
        Mode::Words,
        &Filter::default(),
        5,
        models,
    )
    .expect("search");
    assert_eq!(hits.len(), 5);
    assert!(
        fake.seen().len() > 50,
        "60 candidates read, got {}",
        fake.seen().len()
    );
}

#[test]
fn eval_has_a_reranked_row_only_when_the_second_pass_is_on() {
    let dir = collection(&on(""));
    let qa = fs::read_to_string(dir.path().join(QA_FILE)).expect("questions");
    let mut embedder = FakeEmbedder::new();
    let off = eval::run(dir.path(), &qa, 5, &mut embedder).expect("eval");
    assert_eq!(off.modes.len(), 3);
    assert!(off.modes.iter().all(|mode| mode.p50_ms.is_none()));
    let fake = FakeReranker::new();
    let on = eval::run_in(
        dir.path(),
        None,
        &qa,
        5,
        &mut embedder,
        Some(&fake as &dyn Reranker),
    )
    .expect("eval");
    assert_eq!(on.modes.len(), 4);
    let row = &on.modes[3];
    assert_eq!(row.name, "reranked");
    assert!(row.p50_ms.is_some() && row.p95_ms.is_some());
}

#[cfg(test)]
/// Answers every embedding request with the fake embedder.
struct Fake(Option<Box<dyn basalt_rag_core::embed::Embedder>>);

#[cfg(test)]
impl EmbedderSource for Fake {
    fn embedder(
        &mut self,
        _root: &Path,
        _env: Option<&str>,
        _embed: &config::Embed,
        _progress: &mut dyn FnMut(Progress),
    ) -> basalt_rag_core::Result<&mut dyn basalt_rag_core::embed::Embedder> {
        Ok(self
            .0
            .get_or_insert_with(|| Box::new(FakeEmbedder::new()))
            .as_mut())
    }
}

#[test]
fn the_mcp_server_never_downloads_and_says_the_second_pass_was_not_applied() {
    let home = TempDir::new().expect("home");
    let folder = home.path().join("folders").join("papers");
    fs::create_dir_all(&folder).expect("folder");
    fs::write(folder.join("note0.md"), "The gearbox needs oil.\n").expect("note");
    let mut registry = Registry::load(&home.path().join("collections.toml")).expect("registry");
    init_collection(&folder, Some("papers"), &mut registry).expect("init");
    let config = folder.join("basalt.toml");
    let text = fs::read_to_string(&config).expect("config");
    // `init` may already write a `[retrieve]` table; the setting goes under it, not after it.
    let text = if text.contains("[retrieve]\n") {
        text.replacen(
            "[retrieve]\n",
            &format!("[retrieve]\nrerank = \"{MODEL_NAME}\"\n"),
            1,
        )
    } else {
        format!("{text}{}", on(""))
    };
    fs::write(&config, text).expect("config");
    sync_with(&folder, &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    // The server reads its models from BASALT_HOME, so the test must point it at the temp home.
    std::env::set_var("BASALT_HOME", home.path());
    let params = SearchParams {
        question: "gearbox oil".to_owned(),
        collections: None,
        limit: None,
        filter: None,
    };
    let document = tools::search(&mut Fake(None), &registry, home.path(), &params).expect("search");
    let notice = document["notice"].as_str().expect("notice");
    assert!(
        notice.contains("The second pass was not applied"),
        "{document}"
    );
    assert!(!models_dir(home.path()).exists(), "nothing was downloaded");
    let results = document["results"].as_array().expect("results");
    assert!(results.iter().all(|r| r.get("rerank_score").is_none()));
}

#[test]
fn with_parents_the_second_pass_reads_the_small_passage_and_returns_the_parent() {
    let dir = copied(&on(""));
    let config = dir.path().join("basalt.toml");
    let text = fs::read_to_string(&config).expect("config");
    fs::write(
        &config,
        text.replacen("[chunk]\n", "[chunk]\nparent = true\n", 1),
    )
    .expect("config");
    // One long section, far over the passage size, so its parent is longer than any passage.
    let long = format!(
        "# Gearbox\n\n{}",
        "The gearbox needs oil every season and the seal is checked.\n\n".repeat(120)
    );
    fs::write(dir.path().join("notes").join("long.md"), long).expect("note");
    sync_with(dir.path(), &mut FakeEmbedder::new(), &mut |_| {}).expect("sync");
    let fake = FakeReranker::new();
    let hits = search(dir.path(), "gearbox oil", Some(&fake));
    let read = fake.seen();
    assert!(!read.is_empty(), "the second pass read passages");
    let longest_read = read.iter().map(String::len).max().unwrap_or(0);
    let hit_lengths: Vec<usize> = hits
        .iter()
        .map(|hit| hit.entry.passage.text.len())
        .collect();
    let read_lengths: Vec<usize> = read.iter().map(String::len).collect();
    assert!(
        hit_lengths.iter().any(|&len| len > longest_read),
        "a parent is returned, longer than any passage the model read: hits {hit_lengths:?}, reads {read_lengths:?}"
    );
}
