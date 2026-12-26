//! The `Chunker` contract suite.

use basalt_rag_core::chunk::{Chars, Splitter};
use basalt_rag_core::contract::{Chunker, Content, Cut, Strategy};
use basalt_rag_core::plan::Limits;

static CHARS: Chars = Chars;

/// A cut of the markdown strategy, measured in characters.
fn cut(max_chars: usize, overlap_chars: usize) -> Cut<'static> {
    Cut {
        limits: Limits {
            max_chars,
            overlap_chars,
        },
        strategy: Strategy::Markdown,
        threshold: 0.9,
        measure: &CHARS,
        sentence_vectors: None,
        parent_max: None,
        context: false,
        model: None,
    }
}

fn roomy() -> Cut<'static> {
    cut(10_000, 0)
}

/// Runs the `Chunker` contract against `chunker`: every kind of content gives passages that
/// carry its text, and a small limit gives more than one passage.
pub fn check_chunker(chunker: &dyn Chunker) {
    let markdown = Content::Text {
        markdown: true,
        text: "# Intro\n\nalpha\n\n## Part\n\nbeta\n".to_owned(),
        fields: Vec::new(),
        fields_ok: true,
    };
    let passages = chunker.chunk(&markdown, &roomy()).unwrap();
    assert!(!passages.is_empty());
    assert!(passages.iter().any(|p| p.text.contains("alpha")));
    assert!(passages.iter().any(|p| p.text.contains("beta")));
    assert!(passages.iter().any(|p| p.heading_path == "Intro > Part"));

    let plain = Content::Text {
        markdown: false,
        text: "gamma\n\ndelta\n".to_owned(),
        fields: Vec::new(),
        fields_ok: true,
    };
    let passages = chunker.chunk(&plain, &roomy()).unwrap();
    assert!(passages.iter().any(|p| p.text.contains("gamma")));
    assert!(passages.iter().all(|p| p.page_start.is_none()));

    let pages = Content::Pages(vec![(1, "epsilon".to_owned()), (2, "zeta".to_owned())]);
    let passages = chunker.chunk(&pages, &roomy()).unwrap();
    assert_eq!(passages.first().and_then(|p| p.page_start), Some(1));
    assert_eq!(passages.last().and_then(|p| p.page_end), Some(2));

    let small = cut(20, 0);
    let long = Content::Text {
        markdown: false,
        text: "one one one\n\ntwo two two\n\nthree three three\n".to_owned(),
        fields: Vec::new(),
        fields_ok: true,
    };
    assert!(chunker.chunk(&long, &small).unwrap().len() > 1);
}

#[test]
fn the_splitter_meets_the_chunker_contract() {
    check_chunker(&Splitter);
}
