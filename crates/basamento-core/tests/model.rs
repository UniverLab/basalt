//! Downloads and runs the real model. Ignored by default: run with `cargo test -- --ignored`.
#![cfg_attr(
    test,
    allow(
        clippy::string_slice,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use basamento_core::embed::fetch::HttpFetcher;
use basamento_core::embed::{self, DIMENSIONS, MODEL_ID};
use tempfile::TempDir;

#[test]
#[ignore = "downloads the real model and ONNX Runtime"]
fn the_real_model_embeds_passages_and_queries() {
    let home = TempDir::new().expect("temp home");
    let settings = basamento_core::config::Embed {
        provider: "onnx".to_owned(),
        model: MODEL_ID.to_owned(),
        local: Default::default(),
        api_key_env: None,
        base_url: None,
        dimensions: None,
        price_per_million_tokens: None,
    };
    let mut embedder = embed::load_embed(
        home.path(),
        &home.path().join("basamento.toml"),
        &settings,
        &HttpFetcher,
        &mut |_| {},
    )
    .expect("model loads");
    assert_eq!(embedder.model_id(), MODEL_ID);
    let passages = embedder
        .embed_passages(&["La caja de cambios necesita aceite.", "Gearbox oil is due."])
        .expect("passages embed");
    let query = embedder
        .embed_query("aceite para la caja")
        .expect("query embeds");
    assert_eq!(passages.len(), 2);
    assert_eq!(query.len(), DIMENSIONS);
    let norm: f32 = query.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "vectors are normalised");
    let similarity = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    assert!(similarity(&query, &passages[0]) > similarity(&query, &passages[1]));
}
