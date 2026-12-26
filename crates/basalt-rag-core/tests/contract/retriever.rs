//! The `Retriever` contract suite.

use basalt_rag_core::contract::{Retriever, Store};
use basalt_rag_core::filter::Filter;
use basalt_rag_core::index::Index;
use basalt_rag_core::query::{Hit, Mode};
use basalt_rag_core::retrieve::HybridRetriever;
use tempfile::TempDir;

use crate::store::{fill, unit};

/// Runs the `Retriever` contract against a store that holds `a.md` (words "alpha", vector
/// axis 0) and `b.md` (words "gamma", vector axis 1).
pub fn check_retriever(retriever: &dyn Retriever, store: &dyn Store) {
    let words = retriever
        .retrieve(store, "alpha", None, Mode::Words, &Filter::default(), 10)
        .unwrap();
    assert_files(&words, &["a.md"]);
    assert_eq!(words[0].found_by, Mode::Words);

    let meaning = retriever
        .retrieve(
            store,
            "",
            Some(&unit(1)),
            Mode::Meaning,
            &Filter::default(),
            10,
        )
        .unwrap();
    assert_eq!(
        meaning[0].entry.file, "b.md",
        "the nearest vector ranks first"
    );
    assert_eq!(meaning[0].found_by, Mode::Meaning);

    let hybrid = retriever
        .retrieve(
            store,
            "alpha",
            Some(&unit(0)),
            Mode::Hybrid,
            &Filter::default(),
            10,
        )
        .unwrap();
    assert_files(&hybrid, &["a.md", "b.md"]);
    assert_eq!(hybrid[0].found_by, Mode::Hybrid);
    assert_eq!(hybrid[0].ranks.words, Some(1));
    assert_eq!(hybrid[0].ranks.meaning, Some(1));
    assert!(hybrid[0].score > hybrid[1].score);

    // A question of which a passage holds only some words: hybrid search finds that passage by
    // its word, while words mode, which needs every word, finds none.
    let partial = retriever
        .retrieve(
            store,
            "alpha zeta",
            Some(&unit(1)),
            Mode::Hybrid,
            &Filter::default(),
            10,
        )
        .unwrap();
    let by_word = partial
        .iter()
        .find(|hit| hit.entry.file == "a.md")
        .expect("hybrid search finds a.md, which holds alpha");
    assert_eq!(by_word.found_by, Mode::Hybrid);
    assert_eq!(by_word.ranks.words, Some(1));
    assert!(retriever
        .retrieve(
            store,
            "alpha zeta",
            None,
            Mode::Words,
            &Filter::default(),
            10
        )
        .unwrap()
        .is_empty());

    let limited = retriever
        .retrieve(
            store,
            "alpha",
            Some(&unit(0)),
            Mode::Hybrid,
            &Filter::default(),
            1,
        )
        .unwrap();
    assert_eq!(limited.len(), 1, "the limit caps the result");

    assert!(retriever
        .retrieve(store, "   ", None, Mode::Words, &Filter::default(), 10)
        .unwrap()
        .is_empty());
    assert!(
        retriever
            .retrieve(store, "alpha", None, Mode::Meaning, &Filter::default(), 10)
            .is_err(),
        "a meaning search without a vector is refused"
    );
}

fn assert_files(hits: &[Hit], expected: &[&str]) {
    let files: Vec<&str> = hits.iter().map(|hit| hit.entry.file.as_str()).collect();
    assert_eq!(files, expected);
}

#[test]
fn the_hybrid_retriever_meets_the_retriever_contract() {
    let dir = TempDir::new().unwrap();
    let mut index = Index::open(dir.path()).unwrap();
    fill(&mut index, "a.md", "alpha beta", 0);
    fill(&mut index, "b.md", "gamma delta", 1);
    check_retriever(&HybridRetriever::default(), &index);
}
