//! The `Embedder` contract suite.

use basalt_rag_core::embed::fake::FakeEmbedder;
use basalt_rag_core::embed::{Embedder, DIMENSIONS};

/// Runs the `Embedder` contract against `embedder`: one vector per text, each of the length
/// it reports, the same text giving the same vector, and an empty batch giving nothing.
pub fn check_embedder(embedder: &mut dyn Embedder) {
    assert!(!embedder.model_id().is_empty(), "a model has a name");
    assert_eq!(embedder.dimensions(), DIMENSIONS);

    let vectors = embedder.embed_passages(&["alpha", "beta"]).unwrap();
    assert_eq!(vectors.len(), 2, "one vector per text");
    assert!(vectors.iter().all(|vector| vector.len() == DIMENSIONS));
    assert_ne!(
        vectors[0], vectors[1],
        "different texts give different vectors"
    );

    let again = embedder.embed_passages(&["alpha"]).unwrap();
    assert_eq!(again[0], vectors[0], "the same text gives the same vector");

    let query = embedder.embed_query("alpha").unwrap();
    assert_eq!(
        query.len(),
        DIMENSIONS,
        "a query has the same length as a passage"
    );

    assert!(embedder.embed_passages(&[]).unwrap().is_empty());
}

#[test]
fn the_fake_embedder_meets_the_embedder_contract() {
    check_embedder(&mut FakeEmbedder::new());
}
